//! Bounded `klaw::history` checks of the crate's stateful readers and writers, each replayed from
//! scratch beside a reference written from the documented contract.
#![forbid(unsafe_code)]

#[path = "model/demux.rs"]
mod demux;
#[path = "model/index.rs"]
mod index;
#[path = "model/recording.rs"]
mod recording;

use kodecs_mp4::{
	Error, FourCC,
	fmp4::{Brands, InitTrack, Input, Limits, Mux, Run, RunFlags, TrackKind},
};
use std::num::NonZeroU32;

/// What every call returns once an error has ended its reader or writer.
const POISONED: Error = Error::State;

const LIMITS: Limits = Limits {
	metadata: 8192,
	samples: 64,
	media: 1 << 20,
};

/// The duration of each sample, in ticks of its track.
const TICKS: u32 = 10;

fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
	let size = u32::try_from(body.len() + 8).unwrap();
	[&size.to_be_bytes()[..], kind, body].concat()
}

/// An `ftyp` and a `moov` with one audio track, whose `trex` gives samples [`TICKS`].
fn init(id: u32) -> Vec<u8> {
	let mut entry = [0; 28];
	entry[7] = 1;
	let track = InitTrack {
		id: NonZeroU32::new(id).unwrap(),
		timescale: NonZeroU32::new(1000).unwrap(),
		kind: TrackKind::Audio,
		entry_kind: FourCC::new(*b"mp4a"),
		entry_body: &entry,
		duration: TICKS,
		size: 0,
		flags: 0,
		media_start: None,
	};
	let brands = Brands {
		major: FourCC::new(*b"isom"),
		minor: 0,
		compatible: &[],
	};
	let mut out = Vec::new();
	Mux::init(brands, &[track], |bytes| out.extend(bytes)).unwrap();
	out
}

/// A `moof` and its `mdat`, and where the `mdat` starts.
fn fragment(id: u32, at: u64, samples: &[&[u8]], duration: Option<u32>) -> (Vec<u8>, usize) {
	let samples: Vec<_> = samples
		.iter()
		.map(|data| Input {
			data,
			duration,
			composition: None,
		})
		.collect();
	let mut out = Vec::new();
	Mux::new(LIMITS)
		.fragment(Run::new(id, 1, at, RunFlags::Inherited), &samples, |bytes| {
			out.extend(bytes);
		})
		.unwrap();
	let moof = u32::from_be_bytes(out[..4].try_into().unwrap());
	(out, moof as usize)
}
