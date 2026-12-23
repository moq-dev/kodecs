//! `mpegts_step`: `flags split stream...`. Flag bit 0 reads the program clock as elapsed time.
//! `split` cuts the stream into the chunks it arrives in.

use std::time::Instant;

use super::demux::Program;
use super::usage::{Cap, measure};
use super::{CAPTURES, Trace, build, chunks};
use crate::clock::Liveness;
use crate::demux::Demux;
use crate::packet::Listing;
use crate::psi::PatUpdate;
use crate::step::{Routes, Steps, Verdict};

const CLOCKED: u8 = 1;

const CAP: Cap = Cap {
	peak: (1 << 16, 64),
	allocated: (1 << 16, 512),
	work: (1 << 12, 64),
};

/// Judge and route `data` in the chunks `split` cuts, starting over at every restart.
fn judge(flags: u8, split: u8, data: &[u8]) -> ((u64, u64), u64) {
	let mut demux = Demux::default();
	let (mut steps, mut program, mut clock) = (Steps::default(), Program::default(), Liveness::default());
	let mut trace = Trace::default();
	let now = Instant::now();
	let (mut packets, mut restarted) = (0u64, None);
	let mut chunks = chunks(split, data);
	loop {
		let chunk = chunks.next();
		if let Some(chunk) = chunk {
			demux.push(chunk, now.into());
		} else if !steps.settle() {
			break;
		}
		loop {
			let sections = |pid| {
				program
					.listed
					.get(&pid)
					.is_some_and(|listing: &Listing| !listing.sections)
			};
			let mut routes = Routes::new(&program.listed, &sections);
			routes.pcr_pid = program.pcr_pid;
			routes.now = clock.now().filter(|_| flags & CLOCKED != 0);
			routes.identity = program.identity;
			routes.pmt = program.pmt.as_ref();
			routes.program = program.number;
			match steps.judge(&demux, &routes) {
				Verdict::Hold => break,
				Verdict::Restart(step) => {
					assert_ne!(
						restarted,
						Some(packets),
						"a new identity restarts before its first packet"
					);
					restarted = Some(packets);
					trace.event((packets, step));
					(steps, program, clock) = (Steps::default(), Program::default(), Liveness::default());
					continue;
				}
				Verdict::Route => {}
			}
			let Some(packet) = demux.next() else {
				break;
			};
			packets += 1;
			if program.pcr_pid == Some(packet.pid)
				&& let Some(pcr) = packet.pcrs.get(&packet.pid).filter(|pcr| pcr.count == packet.count)
			{
				clock.pcr(pcr.raw);
			}
			if let Some(PatUpdate::Changed(pat)) = &packet.pat {
				program.pat(pat);
			}
			if let Some(pmt) = program.table(packet.pid, packet.pkt, packet.continuation) {
				let new = Listing::table(&pmt);
				steps.revise(&program.listed, &new, pmt.pcr_pid);
				program.listed = new;
				program.pcr_pid = pmt.pcr_pid;
			}
		}
		demux.drain();
	}
	trace.event(packets);
	(trace.finish(), packets)
}

pub fn step(input: &[u8]) -> bool {
	let [flags, split, data @ ..] = input else {
		return false;
	};
	let (whole, usage) = measure(|| judge(*flags, 0, data));
	CAP.check(data.len(), usage);
	if *split != 0 {
		let (cut, usage) = measure(|| judge(*flags, *split, data));
		CAP.check(data.len(), usage);
		assert_eq!(whole, cut, "the verdicts depend on the chunks");
	}
	whole.1 > 0
}

pub(super) fn seeds() -> Vec<Vec<u8>> {
	CAPTURES
		.iter()
		.copied()
		.map(<[u8]>::to_vec)
		.chain(build::streams())
		.enumerate()
		.map(|(index, stream)| [&[index as u8, 60 + index as u8][..], &stream].concat())
		.collect()
}
