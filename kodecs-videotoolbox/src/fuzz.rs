//! Test support, enabled by the `fuzz` feature: the fuzz target body and its seeds.
//!
//! `videotoolbox_stream` feeds hostile access units through the framing and the decoder's state
//! over a scripted session. The body lives here rather than in `fuzz/fuzz_targets/` so the tests
//! replay it on stable, and so it can reach crate-private state.
//!
//! It tracks the crate's internals, so it can change in any release. See `fuzz/README.md` for the workflow.

use std::cell::Cell;

use crate::sink::Sink;
use crate::stream::{Session, Stream};
use crate::{AccessUnit, Codec, EncodedFrame, Error, ParameterSets, Range};
use kodecs_h265::{Nalu, Units};

/// One fuzz target body. It returns how many pictures came out.
pub type Target = fn(&[u8]) -> usize;

/// Every target, keyed by the name of its `fuzz_targets/<name>.rs` shim.
pub const TARGETS: &[(&str, Target)] = &[("videotoolbox_stream", stream)];

/// An input to start fuzzing `target` from.
#[derive(Debug)]
#[non_exhaustive]
pub struct Seed {
	/// The target's name in [`TARGETS`].
	pub target: &'static str,
	/// The input.
	pub data: Vec<u8>,
}

#[path = "../tests/data/sps.rs"]
mod sps;
pub(crate) use sps::{AVC_SPS, HEVC_SPS};

/// The last byte of a sample that [`Scripted`] refuses or drops.
pub(crate) const REFUSED: u8 = 0xfe;
pub(crate) const DROPPED: u8 = 0xfd;

/// An AVC PPS that [`Scripted`] refuses to open with.
pub(crate) const UNOPENABLE: &[u8] = &[0x68, 0xc0, 0xfe];

thread_local! {
	/// Pictures the scripted sessions have decoded on this thread, which number them.
	static DECODED: Cell<usize> = const { Cell::new(0) };
}

/// A session that decodes any sample but those marked otherwise.
pub(crate) struct Scripted {
	codec: Codec,
	started: bool,
	sink: Sink<Range, Picture>,
}

/// Whether a sample holds an AVC IDR or HEVC random access picture.
fn random_access(codec: Codec, mut sample: &[u8]) -> bool {
	while let Some((&len, rest)) = sample.split_first_chunk() {
		let (nal, rest) = rest.split_at(u32::from_be_bytes(len) as usize);
		if match codec {
			Codec::H264 => nal[0] & 31 == 5,
			Codec::H265 => (16..24).contains(&(nal[0] >> 1)),
		} {
			return true;
		}
		sample = rest;
	}
	false
}

/// A decoded picture, by its order of submission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Picture {
	pub id: usize,
	pub timestamp: u64,
}

impl Session for Scripted {
	type Picture = Picture;

	fn open(codec: Codec, sets: &ParameterSets, range: Range, depth: usize) -> Result<Self, Error> {
		assert_eq!(sets.sequence().expect("the SPS was read before opening").1, range);
		let sets = sets.ordered()?;
		if codec == Codec::H264 && sets.contains(&UNOPENABLE) {
			return Err(Error::Hardware);
		}
		Ok(Self {
			codec,
			started: false,
			sink: Sink::new(range, depth)?,
		})
	}

	fn sink(&self) -> &Sink<Range, Picture> {
		&self.sink
	}
	fn wait(&mut self) -> Result<(), Error> {
		Ok(())
	}
	fn submit(&mut self, sample: &[u8], timestamp: u64, token: *mut std::ffi::c_void) -> Result<(), Error> {
		assert!(
			self.started || random_access(self.codec, sample),
			"started without random access"
		);
		self.started = true;
		let picture = match sample.last() {
			Some(&REFUSED) => return Err(Error::Output("scripted refusal")),
			Some(&DROPPED) => None,
			_ => {
				let id = DECODED.get();
				DECODED.set(id + 1);
				Some(Picture { id, timestamp })
			}
		};
		self.sink.complete(token, picture, false);
		Ok(())
	}
}

/// Decode a list of submissions, as `fuzz/README.md` describes.
pub fn stream(data: &[u8]) -> usize {
	let Some((&mode, mut rest)) = data.split_first() else {
		return 0;
	};
	let codec = if mode & 1 == 0 { Codec::H264 } else { Codec::H265 };
	let width = [1, 2, 3, 4][usize::from(mode >> 2 & 3)];
	let first = DECODED.get();
	let mut decoder = Stream::<Scripted>::new(codec, mode & 2 != 0);
	let mut out = Vec::new();
	while let Some((&[timestamp, high, low], tail)) = rest.split_first_chunk() {
		let len = usize::from(u16::from_be_bytes([high, low])).min(tail.len());
		let (unit, tail) = tail.split_at(len);
		rest = tail;
		framing(codec, unit, width);
		let _ = decoder.submit(unit, timestamp.into());
		while let Some(picture) = decoder.receive().unwrap() {
			out.push(picture);
		}
		let held = DECODED.get() - first - out.len();
		assert!(held <= 16, "holding {held} pictures");
	}
	decoder.flush().unwrap();
	while let Some(picture) = decoder.receive().unwrap() {
		out.push(picture);
	}
	let mut ids: Vec<_> = out.iter().map(|picture| picture.id).collect();
	ids.sort_unstable();
	assert!(ids.into_iter().eq(first..DECODED.get()), "lost or repeated a picture");
	out.len()
}

/// Read one unit alone, as Annex B and as a sample with `width`-byte lengths.
fn framing(codec: Codec, data: &[u8], width: usize) {
	let units = h265_units(data).ok();
	let units = units.map(|units| units.iter().map(|unit| unit.data()).collect());
	assert_eq!(units, split(data), "no damaged unit is skipped");
	let _ = EncodedFrame::from_sample(&ParameterSets::new(codec), data, width, 0);
	let Ok(unit) = AccessUnit::parse(codec, data) else {
		return;
	};
	if codec == Codec::H265 {
		assert!(units.is_some(), "accepted damaged HEVC");
	}
	if let Ok((depth, _)) = unit.parameters.sequence() {
		assert!(depth <= 16, "reorder depth {depth}");
	}
	let frame = EncodedFrame::from_sample(&unit.parameters, &unit.sample, 4, 7);
	if !unit.has_picture || (unit.keyframe && unit.parameters.ordered().is_err()) {
		assert!(frame.is_err());
		return;
	}
	let frame = frame.expect("a parsed picture converts back");
	assert_eq!((frame.timestamp, frame.keyframe), (7, unit.keyframe));
	let mut again = AccessUnit::parse(codec, &frame.payload).expect("a converted picture parses");
	if !unit.keyframe {
		// Only a keyframe repeats its parameter sets.
		assert_eq!(again.parameters, ParameterSets::new(codec));
		again.parameters = unit.parameters.clone();
	}
	assert_eq!(again, unit);
}

/// The units of an H.265 access unit. [`Units`] skips those with a damaged header, so this fails
/// unless each start code leads to the unit it returns and only zeros follow the last.
fn h265_units(stream: &[u8]) -> Result<Vec<Nalu<'_>>, Error> {
	const INVALID: Error = Error::Bitstream("invalid Annex B");
	let mut units = Units::new(stream);
	let mut found = Vec::new();
	loop {
		let start = stream.len() - units.left();
		let unit = units.next(stream.len()).map_err(|_| INVALID)?;
		let read = &stream[start..stream.len() - units.left()];
		match (unit, read.iter().position(|&byte| byte != 0)) {
			(None, None) => return Ok(found),
			(Some(unit), Some(zeros @ 2..)) if read[zeros] == 1 && read[zeros + 1..].starts_with(unit.data()) => {
				found.push(unit);
			}
			_ => return Err(INVALID),
		}
	}
}

/// The H.265 units of a stream, or `None` if any is damaged, by splitting first.
fn split(stream: &[u8]) -> Option<Vec<&[u8]>> {
	let mut rest = stream;
	let mut found = Vec::new();
	let zeros = stream.iter().take_while(|&&byte| byte == 0).count();
	if zeros < stream.len() && (zeros < 2 || stream[zeros] != 1) {
		return None;
	}
	while let Some(unit) = kodecs_h264::split_annex_b(&mut rest, stream.len()).ok()? {
		found.push(kodecs_h265::Nalu::new(unit, stream.len()).ok()?.data());
	}
	Some(found)
}

/// Streams of both codecs with reordering, refusals, drops, sequence changes and restarts.
pub fn seeds() -> Vec<Seed> {
	let avc_pps: &[u8] = &[0x68, 0xe0];
	let avc: &[(u8, &[&[u8]])] = &[
		(0, &[&[9, 0xf0], AVC_SPS, avc_pps, &[6, 0x80], &[0x65, 1]]),
		(1, &[&[0x41, 1]]),
		(2, &[&[0x41, REFUSED]]),
		(3, &[AVC_SPS, avc_pps, &[0x65, 1]]),
		(4, &[AVC_SPS, UNOPENABLE, &[0x65, 1]]),
		(0, &[AVC_SPS, avc_pps, &[0x65, 1], &[0x41, 1]]),
		(1, &[&[0x41, DROPPED]]),
		(2, &[&[0x67, 1], &[0x65, 1]]),
	];
	let (vps, pps): (&[u8], &[u8]) = (&[0x40, 1, 1], &[0x44, 1, 0xc0]);
	let hevc: &[(u8, &[&[u8]])] = &[
		(4, &[vps, HEVC_SPS, pps]),
		(4, &[&[0x46, 1, 0x50], &[0x2a, 1, 4]]),
		(2, &[&[0x10, 1, 4]]),
		(8, &[&[2, 1, 4]]),
		(6, &[&[2, 1, 4], &[0x48, 1]]),
		(1, &[vps, HEVC_SPS, pps, &[0x2a, 1, 4]]),
		(0, &[&[0x10, 1, 4]]),
		(3, &[&[2, 1, REFUSED]]),
		(9, &[&[0x26, 1, 4]]),
	];
	let mut seeds = Vec::new();
	for (codec, units) in [(0, avc), (1, hevc)] {
		for options in [0, 2, 4, 12] {
			let mut data = vec![codec | options];
			for &(timestamp, nals) in units {
				let unit = annex_b(nals);
				let len = u16::try_from(unit.len()).expect("a seed unit is short");
				data.push(timestamp);
				data.extend(len.to_be_bytes());
				data.extend(unit);
			}
			seeds.push(Seed {
				target: "videotoolbox_stream",
				data,
			});
		}
	}
	seeds
}

pub(crate) fn annex_b(nals: &[&[u8]]) -> Vec<u8> {
	nals.iter().flat_map(|nal| [&[0, 0, 0, 1], *nal].concat()).collect()
}

#[cfg(test)]
mod test;
