//! `mpegts_release_clock`: `flags split packets...`. Flag bit 0 declares a PCR PID, bit 1 releases
//! runs immediately, bit 2 loses packets between reads and bit 3 selects program 1. `split` cuts the packets into reads.

use std::time::Instant;

use bytes::Bytes;

use super::usage::{Cap, measure};
use super::{CAPTURES, Rng, build};
use crate::Pid;
use crate::packet::PACKET_SIZE;
use crate::release_clock::{Clock, Input, Timed};

const DECLARED: u8 = 1;
const IMMEDIATE: u8 = 2;
const LOSSY: u8 = 4;
const SELECTED: u8 = 8;

const CAP: Cap = Cap {
	peak: (1 << 16, 64),
	allocated: (1 << 16, 256),
	work: (1 << 12, 64),
};

/// Everything released so far, checked against the packets read.
struct Released<'a> {
	data: &'a [u8],
	/// Bytes released.
	at: usize,
	last: Option<(std::time::Duration, u64)>,
	/// Reads whose attachment came back.
	attached: u32,
	/// Where each read began.
	reads: Vec<usize>,
}

impl Released<'_> {
	fn run(&mut self, run: Timed<u32>) {
		let end = self.at + run.payload.len();
		assert!(!run.payload.is_empty());
		assert_eq!(run.payload[..], self.data[self.at..end], "packets out of order");
		if let Some(read) = run.attached {
			assert_eq!(read, self.attached, "attachments out of order");
			assert_eq!(self.reads[read as usize], self.at, "an attachment off its read");
			self.attached += 1;
		}
		if let Some((timestamp, restart)) = self.last {
			assert!(run.timestamp >= timestamp, "the recovered clock ran back");
			assert!(run.restart >= restart);
		}
		self.last = Some((run.timestamp, run.restart));
		self.at = end;
	}
}

fn release(flags: u8, split: u8, data: &[u8]) -> bool {
	let mut clock = Clock::<u32>::default();
	clock
		.declare(
			(flags & DECLARED != 0).then_some(build::VIDEO),
			(flags & SELECTED != 0).then_some(1),
		)
		.expect("a media PID");
	let now = Instant::now();
	let mut rng = Rng::new(split);
	let mut released = Released {
		data,
		at: 0,
		last: None,
		attached: 0,
		reads: Vec::new(),
	};
	let mut pushed = 0;
	while pushed < data.len() {
		let left = data.len() - pushed;
		let len = match split {
			0 => left,
			split => ((1 + rng.draw() % usize::from(split)) * PACKET_SIZE).min(left),
		};
		let mut input = Input::new(
			Bytes::copy_from_slice(&data[pushed..pushed + len]),
			now,
			released.reads.len() as u32,
		);
		if flags & LOSSY != 0 {
			match rng.draw() % 8 {
				0 => input.after_loss = true,
				1 if clock.loss().is_err() => return released.at > 0,
				_ => {}
			}
		}
		if clock.push(input).is_err() {
			return released.at > 0;
		}
		released.reads.push(pushed);
		pushed += len;
		loop {
			match clock.next(flags & IMMEDIATE != 0) {
				Ok(Some(run)) => released.run(run),
				Ok(None) => break,
				Err(_) => return released.at > 0,
			}
		}
		let held: usize = clock.held().map(|(_, run)| run.len()).sum();
		assert_eq!(released.at + held, pushed, "packets lost");
		clock.estimate().expect("samples interpolate");
	}
	if clock.finish().is_ok() {
		while let Some(run) = clock.next(false).expect("a finished clock releases its tail") {
			released.run(run);
		}
		assert_eq!(released.at, data.len(), "packets lost at the end");
		assert!(clock.is_empty());
	}
	released.at > 0
}

pub fn release_clock(input: &[u8]) -> bool {
	let [flags, split, data @ ..] = input else {
		return false;
	};
	// The caller frames the packets, so only what is inside them is hostile.
	let mut data = data.as_chunks::<PACKET_SIZE>().0.to_vec();
	for packet in &mut data {
		packet[0] = 0x47;
	}
	let data = data.as_flattened();
	let (released, usage) = measure(|| release(*flags, *split, data));
	CAP.check(data.len(), usage);
	released
}

pub(super) fn seeds() -> Vec<Vec<u8>> {
	let mut out = Vec::new();
	for (index, stream) in CAPTURES
		.iter()
		.copied()
		.map(<[u8]>::to_vec)
		.chain(build::streams())
		.enumerate()
	{
		let split = 1 + index as u8;
		// The last one written carries several programs.
		let selected = if index + 1 == CAPTURES.len() + build::streams().len() {
			SELECTED
		} else {
			0
		};
		out.push([&[selected | (IMMEDIATE * (index as u8 % 2)), split][..], &stream].concat());
		out.push([&[selected | LOSSY, split][..], &stream].concat());
	}
	out.push([&[DECLARED, 0][..], &build::streams()[2]].concat());
	assert_eq!(build::VIDEO, Pid(0x100));
	out
}
