//! What reading a stream costs a packet: routing it, following its program, and recovering the
//! clock it was sent on.
//!
//! Run with `cargo bench -p kodecs-mpegts --bench read`.

use std::collections::HashMap;
use std::fmt;
use std::time::Instant;

use bytes::Bytes;
use kodecs_mpegts::Pid;
use kodecs_mpegts::clock::Liveness;
use kodecs_mpegts::demux::Demux;
use kodecs_mpegts::packet::{Listing, SectionReassembler};
use kodecs_mpegts::psi::{PatUpdate, Pmt, crc_ok};
use kodecs_mpegts::release_clock;
use kodecs_mpegts::step::{Routes, Steps, Verdict};
use swole::bench;

/// A broadcast encoder's MPEG-2 video and AC-3, with its tables and SI.
const CAPTURE: &[u8] = include_bytes!("../src/fuzz/captures/kyrion_mpeg2av_ac3.ts");
/// Whole packets, as many as an Ethernet frame carries.
const DATAGRAM: usize = 7 * 188;

/// How many times over the capture plays. Every loop rewinds its clocks, so packets are held while
/// those after them are read ahead to judge the step.
#[derive(Clone, Copy)]
struct Loops(usize);

impl fmt::Display for Loops {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		write!(f, "loops_{}", self.0)
	}
}

fn stream(loops: Loops) -> (Vec<u8>, Instant) {
	(CAPTURE.repeat(loops.0), Instant::now())
}

fn packets(Loops(loops): Loops) -> u64 {
	(CAPTURE.len() * loops / 188) as u64
}

#[bench(args = [Loops(1), Loops(4)], setup = stream, items = packets)]
fn demux((stream, now): &mut (Vec<u8>, Instant)) -> usize {
	let mut demux = Demux::new(true);
	let mut sections = 0;
	for datagram in stream.chunks(DATAGRAM) {
		demux.push(datagram, (*now).into());
		while let Some(packet) = demux.next() {
			sections += packet.sections.len();
		}
		demux.drain();
	}
	sections
}

/// One program's routes, as an import keeps them.
#[derive(Default)]
struct Program {
	steps: Steps,
	identity: Option<(u16, u16)>,
	pmt: Option<(Pid, SectionReassembler)>,
	pcr_pid: Option<Pid>,
	listed: HashMap<Pid, Listing>,
	liveness: Liveness,
}

/// Counts the restarts.
#[bench(args = [Loops(1), Loops(4)], setup = stream, items = packets)]
fn follow((stream, now): &mut (Vec<u8>, Instant)) -> usize {
	let mut demux = Demux::new(true);
	let mut program = Program::default();
	let mut restarts = 0;
	let mut datagrams = stream.chunks(DATAGRAM);
	loop {
		match datagrams.next() {
			Some(datagram) => demux.push(datagram, (*now).into()),
			// Packets held at the end route once nothing more can come.
			None if program.steps.settle() => {}
			None => break,
		}
		loop {
			let listed = &program.listed;
			let timed = |pid: Pid| listed.get(&pid).is_some_and(|listing| !listing.sections);
			let mut routes = Routes::new(listed, &timed);
			routes.pcr_pid = program.pcr_pid;
			routes.now = program.liveness.now();
			routes.identity = program.identity;
			routes.pmt = program.pmt.as_ref();
			routes.program = program.identity.map(|(_, number)| number);
			match program.steps.judge(&demux, &routes) {
				Verdict::Hold => break,
				Verdict::Restart(_) => {
					restarts += 1;
					program = Program::default();
					continue;
				}
				_ => {}
			}
			let Some(packet) = demux.next() else { break };
			if let Some(PatUpdate::Changed(pat)) = &packet.pat
				&& let Some(entry) = pat.programs.iter().find(|entry| entry.program_number != 0)
			{
				program.identity = Some((pat.transport_stream_id, entry.program_number));
				program.pmt = Some((entry.pmt_pid, SectionReassembler::default()));
			}
			if let Some((_, reader)) = program.pmt.as_mut().filter(|(pid, _)| *pid == packet.pid) {
				let mut sections = Vec::new();
				reader.push(packet.pkt, packet.continuation, &mut sections);
				for pmt in sections
					.iter()
					.filter(|pmt| crc_ok(pmt))
					.filter_map(|pmt| Pmt::parse(pmt))
				{
					let listed = Listing::table(&pmt);
					program.steps.revise(&program.listed, &listed, pmt.pcr_pid);
					(program.listed, program.pcr_pid) = (listed, pmt.pcr_pid);
				}
			}
			if let Some(pcr) = program.pcr_pid.and_then(|pid| packet.pcrs.get(&pid))
				&& pcr.count == packet.count
			{
				program.liveness.pcr(pcr.raw);
			}
		}
		demux.drain();
	}
	restarts
}

#[bench(args = [Loops(1), Loops(4)], setup = stream, items = packets)]
fn release((stream, now): &mut (Vec<u8>, Instant)) -> usize {
	let mut clock = release_clock::Clock::<()>::default();
	let mut runs = 0;
	for datagram in stream.chunks(DATAGRAM) {
		clock
			.push(release_clock::Input::new(Bytes::copy_from_slice(datagram), *now, ()))
			.unwrap();
		while clock.next(false).unwrap().is_some() {
			runs += 1;
		}
	}
	runs
}

fn main() {
	swole::main();
}
