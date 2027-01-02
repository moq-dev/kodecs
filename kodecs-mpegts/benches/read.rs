//! What reading a stream costs a packet: routing it, following its program, and recovering the
//! clock it was sent on.
//!
//! Run with `cargo bench -p kodecs-mpegts --bench read`.

use std::collections::HashMap;
use std::fmt;
use std::time::Instant;

use bytes::Bytes;
use kodecs_mpegts::Pid;
use kodecs_mpegts::clock::{Liveness, ProgramClock, Span};
use kodecs_mpegts::demux::{Demux, Packet};
use kodecs_mpegts::health::Continuation;
use kodecs_mpegts::packet::Listing;
use kodecs_mpegts::psi::PatUpdate;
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
		while let Some(packet) = demux.next().unwrap() {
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
	pmt_pid: Option<Pid>,
	pcr_pid: Option<Pid>,
	listed: HashMap<Pid, Listing>,
	liveness: Liveness,
	/// The PES starts not yet placed.
	spans: Vec<Span>,
	placed: usize,
}

impl Program {
	/// Place each PES between the PCRs either side of it, and time its stream.
	fn time(&mut self, packet: &Packet) -> bool {
		let Some(clock) = self.pcr_pid.and_then(|pid| packet.clock(pid)) else {
			return false;
		};
		if self.pcr_pid == Some(packet.pid) {
			for span in &mut self.spans {
				span.place(clock);
			}
			let before = self.spans.len();
			self.spans.retain(|span| span.ticks().is_none());
			self.placed += before - self.spans.len();
		}
		let starts = packet.pkt[1] & 0x40 != 0
			&& packet.continuation != Continuation::Duplicate
			&& self.listed.get(&packet.pid).is_some_and(|listing| !listing.sections);
		if starts {
			self.spans.extend(clock.span(packet.offset));
			self.liveness.delivered(packet.pid, 1, Some(clock.elapsed()));
		}
		starts
	}
}

/// Counts the restarts.
#[bench(args = [Loops(1), Loops(4)], setup = stream, items = packets)]
fn follow((stream, now): &mut (Vec<u8>, Instant)) -> usize {
	read::<false>(stream, *now)
}

/// [`follow`], and time every PES on the program clock and by TR 101 290. Counts the PES placed.
#[bench(args = [Loops(1), Loops(4)], setup = stream, items = packets)]
fn import((stream, now): &mut (Vec<u8>, Instant)) -> usize {
	read::<true>(stream, *now)
}

fn read<const TIMED: bool>(stream: &[u8], now: Instant) -> usize {
	let mut demux = Demux::new(true);
	let mut program = Program::default();
	let (mut restarts, mut placed) = (0, 0);
	let mut datagrams = stream.chunks(DATAGRAM);
	loop {
		match datagrams.next() {
			Some(datagram) => demux.push(datagram, now.into()),
			// Packets held at the end route once nothing more can come.
			None if program.steps.settle() => {}
			None => break,
		}
		loop {
			let listed = &program.listed;
			let timed = |pid: Pid| listed.get(&pid).is_some_and(|listing| !listing.sections);
			let mut routes = Routes::new(listed, &timed);
			routes.pcr_pid = program.pcr_pid;
			routes.identity = program.identity;
			routes.pmt_pid = program.pmt_pid;
			routes.program = program.identity.map(|(_, number)| number);
			match program.steps.judge(&demux, &routes).unwrap() {
				Verdict::Hold => break,
				Verdict::Restart(_) => {
					restarts += 1;
					placed += program.placed;
					program = Program::default();
					// A new identity reads what is left, as from another source.
					let rest = demux.remainder();
					demux = Demux::new(true);
					for (bytes, arrival) in rest {
						demux.push(&bytes, arrival);
					}
					continue;
				}
				_ => {}
			}
			let Some(packet) = demux.next().unwrap() else { break };
			if let Some(PatUpdate::Changed(pat)) = &packet.pat
				&& let Some(entry) = pat.programs.iter().find(|entry| entry.program_number != 0)
			{
				program.identity = Some((pat.transport_stream_id, entry.program_number));
				program.pmt_pid = Some(entry.pmt_pid);
			}
			for pmt in packet.pmts {
				let listed = Listing::table(pmt);
				program.steps.revise(&program.listed, &listed);
				if TIMED {
					for &pid in listed.keys() {
						program
							.liveness
							.register(pid, packet.clock(packet.pid).map(ProgramClock::elapsed));
					}
				}
				(program.listed, program.pcr_pid) = (listed, pmt.pcr_pid);
			}
			let pid = packet.pid;
			if TIMED && program.time(&packet) {
				demux.pts(pid);
			}
		}
		demux.drain();
	}
	match TIMED {
		true => placed + program.placed + demux.errors().pids().len(),
		false => restarts,
	}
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
