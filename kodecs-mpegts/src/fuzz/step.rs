//! `mpegts_step`: `flags split stream...`. Flag bit 0 leaves the program without a clock. `split` cuts
//! the stream into the chunks it arrives in.

use std::time::Instant;

use super::demux::Program;
use super::usage::{Cap, measure};
use super::{CAPTURES, Trace, build, chunks};
use crate::demux::Demux;
use crate::packet::Listing;
use crate::psi::PatUpdate;
use crate::step::{Routes, Steps, Verdict};

const CLOCKLESS: u8 = 1;

const CAP: Cap = Cap {
	peak: (1 << 16, 64),
	allocated: (1 << 16, 512),
	work: (1 << 12, 64),
};

/// Judge and route `data` in the chunks `split` cuts, starting over at every restart.
fn judge(flags: u8, split: u8, data: &[u8]) -> ((u64, u64), u64) {
	let mut demux = Demux::default();
	let (mut steps, mut program) = (Steps::default(), Program::default());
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
			routes.pcr_pid = program.pcr_pid.filter(|_| flags & CLOCKLESS == 0);
			routes.identity = program.identity;
			routes.pmt_pid = program.pmt_pid;
			routes.program = program.number;
			match steps.judge(&demux, &routes).unwrap() {
				Verdict::Hold => break,
				Verdict::Restart(step) => {
					assert_ne!(
						restarted,
						Some(packets),
						"a new identity restarts before its first packet"
					);
					restarted = Some(packets);
					trace.event((packets, step));
					(steps, program) = (Steps::default(), Program::default());
					continue;
				}
				Verdict::Route => {}
			}
			let Some(packet) = demux.next().unwrap() else {
				break;
			};
			packets += 1;
			if let Some(PatUpdate::Changed(pat)) = &packet.pat {
				program.pat(pat);
			}
			if let Some(pmt) = program.table(&packet) {
				let new = Listing::table(pmt);
				steps.revise(&program.listed, &new);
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
