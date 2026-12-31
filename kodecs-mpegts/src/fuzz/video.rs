//! `mpegts_video`: `flags cut`, then PES as `stamps delta len(2) data`. Flag bit 0 reads H.265
//! rather than H.264, and bit 1 declares a proportional picture clock. `stamps` bits 0 and 1 give
//! the PES a PTS and a DTS, `delta` 10 ms steps after the last. `cut` streams each PES in
//! fragments, as an import does ahead of the next one.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use bytes::Bytes;

use super::usage::{Cap, measure};
use super::{CAPTURES, Input, Rng, Trace, build};
use crate::demux::Demux;
use crate::error::Result;
use crate::packet::{Payload, payload};
use crate::pes::{Carriage, Pes, Staging};
use crate::psi::PesStart;
use crate::video::{Assembly, Clock, Codec, Timestamp, Unit};

const HEVC: u8 = 1;
const PROPORTIONAL: u8 = 2;

const CAP: Cap = Cap {
	peak: (1 << 17, 256),
	allocated: (1 << 17, 2048),
	work: (1 << 12, 64),
};

/// Time `unit` as an import does, with no parameter sets retained from before it.
pub(super) fn time(clock: &mut Clock, codec: Codec, unit: &Unit) -> Result<Timestamp> {
	let none = std::iter::empty::<&Bytes>();
	let time = match codec {
		Codec::Avc => clock.avc(unit, none),
		Codec::Hevc => clock.hevc(unit, none),
	};
	clock.commit();
	time
}

/// Take every access unit `assembly` can complete, or its first error.
fn drain(assembly: &mut Assembly, codec: Codec, trace: &mut Trace, eof: bool) -> Result<()> {
	while let Some(unit) = assembly.next(eof)? {
		assert!(unit.data.starts_with(&[0, 0, 0, 1]));
		let time = time(&mut assembly.clock, codec, &unit);
		if let Some(pts) = unit.pts {
			assert_eq!(time.as_ref().ok(), Some(&pts), "an explicit PTS was not kept");
		}
		trace.event((unit.pts, unit.reorder, unit.end_sequence, time));
		trace.bytes(&unit.data);
	}
	Ok(())
}

/// Assemble the PES in `input`, each whole or in fragments, up to the first error, or past every
/// one when `resume` starts over after it.
fn assemble(flags: u8, cut: u8, input: &[u8], resume: bool) -> (u64, u64) {
	let codec = if flags & HEVC != 0 { Codec::Hevc } else { Codec::Avc };
	let staging = Arc::<Staging>::default();
	let mut assembly = Assembly::new(codec);
	assembly.clock.temporal_poc = flags & PROPORTIONAL != 0;
	let mut trace = Trace::default();
	let mut rng = Rng::new(cut);
	let (mut input, mut clock) = (Input(input), 0);
	while let Some([stamps, delta, high, low]) = input.array() {
		let data = input.take(u16::from_be_bytes([high, low]).into());
		clock += u64::from(delta) * 900;
		let pts = (stamps & 1 != 0).then_some(clock);
		let start = PesStart {
			header: &[],
			stream_id: 0xe0,
			pts,
			dts: (stamps & 2 != 0).then_some(clock.saturating_sub(3_600)),
			data_len: None,
			data: &[],
		};
		let mut pes = Pes::start(staging.clone(), &start, pts, Carriage::Payload).expect("an empty PES");
		let mut fragments = data;
		let mut result = Ok(());
		while !fragments.is_empty() && result.is_ok() {
			let len = match cut {
				0 => fragments.len(),
				cut => (1 + rng.draw() % usize::from(cut)).min(fragments.len()),
			};
			let (fragment, rest) = fragments.split_at(len);
			fragments = rest;
			result = pes
				.push(fragment)
				.and_then(|()| pes.split())
				.and_then(|part| assembly.push(part))
				.and_then(|()| drain(&mut assembly, codec, &mut trace, false));
		}
		if let Err(err) = result {
			trace.event(err);
			if !resume {
				return trace.finish();
			}
			assembly.reset();
			assert_eq!(
				staging.bytes.load(Ordering::Relaxed),
				0,
				"a reset assembly holds staging"
			);
		}
	}
	if let Err(err) = drain(&mut assembly, codec, &mut trace, true) {
		trace.event(err);
	}
	drop(assembly);
	assert_eq!(staging.usage(), (0, 0), "staging outlives what it was charged for");
	trace.finish()
}

pub fn video(input: &[u8]) -> bool {
	let [flags, cut, data @ ..] = input else {
		return false;
	};
	let (whole, usage) = measure(|| {
		assemble(*flags, 0, data, true);
		assemble(*flags, 0, data, false)
	});
	CAP.check(data.len(), usage);
	let (fragments, usage) = measure(|| assemble(*flags, *cut, data, false));
	CAP.check(data.len(), usage);
	assert_eq!(whole, fragments, "the access units depend on the fragments");
	whole.1 > 0
}

/// One PES record.
fn record(stamps: u8, delta: u8, data: &[u8]) -> Vec<u8> {
	[&[stamps, delta][..], &(data.len() as u16).to_be_bytes(), data].concat()
}

/// The video PES of a capture on PID 0x100, as records.
fn records(stream: &[u8]) -> Vec<u8> {
	let mut demux = Demux::default();
	demux.push(stream, std::time::Instant::now().into());
	let mut units: Vec<Vec<u8>> = Vec::new();
	while let Some(packet) = demux.next().unwrap() {
		let Payload::Bytes(bytes) = payload(packet.pkt) else {
			continue;
		};
		if packet.pid != build::VIDEO {
			continue;
		}
		if packet.pkt[1] & 0x40 != 0 {
			units.push(PesStart::parse(bytes).expect("a capture's PES").data.to_vec());
		} else if let Some(unit) = units.last_mut() {
			unit.extend_from_slice(bytes);
		}
	}
	units
		.iter()
		.enumerate()
		// Leave most to the picture clock.
		.flat_map(|(index, unit)| record(if index % 4 == 0 { 3 } else { 0 }, 4, unit))
		.collect()
}

/// Small access units that each repeat a parameter set, after one storing every PPS id.
fn repeated_sets() -> Vec<u8> {
	// A Constrained Baseline 64x64 stream's SPS, the start of its IDR slice, and its PPS past the id.
	const SPS: [u8; 26] = [
		0, 0, 1, 0x67, 0x42, 0xc0, 0x0a, 0xd9, 0x04, 0x26, 0xc0, 0x44, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03,
		0x00, 0xf0, 0x3c, 0x48, 0x99, 0x20,
	];
	const IDR: [u8; 11] = [0, 0, 1, 0x65, 0x88, 0x84, 0x1d, 0xf1, 0x08, 0x8a, 0xb8];
	const PPS: &str = "10010111000001111001011001";
	let pps = |id: u32| {
		let bits = format!("{:0width$b}{PPS}", id + 1, width = 2 * (id + 1).ilog2() as usize + 1);
		let bytes = bits
			.as_bytes()
			.chunks(8)
			.map(|byte| byte.iter().fold(0, |byte, bit| byte << 1 | (bit - b'0')) << (8 - byte.len()));
		[0, 0, 1, 0x68].into_iter().chain(bytes).collect::<Vec<u8>>()
	};
	let every = (0..256).flat_map(pps).collect::<Vec<_>>();
	let small = record(1, 1, &[&pps(0)[..], &IDR].concat());
	[
		&[0, 0][..],
		&record(1, 0, &[&SPS[..], &every, &IDR].concat()),
		&small.repeat(400),
	]
	.concat()
}

pub(super) fn seeds() -> Vec<Vec<u8>> {
	let mut out = Vec::new();
	for (codec, capture) in [(0, CAPTURES[5]), (HEVC, CAPTURES[6]), (0, CAPTURES[0])] {
		let records = records(capture);
		for cut in [0, 5, 184] {
			out.push([&[codec | PROPORTIONAL, cut][..], &records].concat());
		}
	}
	// Pictures cut across PES, partitions, and an end of sequence.
	let picture = build::picture(40);
	let split = [
		record(1, 4, &picture[..3]),
		record(1, 4, &picture[3..]),
		record(0, 0, &[0, 0, 1, 2, 0x80, 1, 0, 0, 1, 3, 1, 0, 0, 1, 10]),
		record(3, 4, &picture),
	];
	out.push([&[0, 1][..], &split.concat()].concat());
	// One NAL across many small PES.
	let tiny = record(1, 1, &[0xab; 3]).repeat(400);
	out.push([&[0, 2][..], &record(1, 0, &picture), &tiny].concat());
	out.push(repeated_sets());
	out.push([&[HEVC, 2][..], &record(1, 0, &[0, 0, 1, 0x26, 1, 0x80, 1]), &tiny].concat());
	out
}
