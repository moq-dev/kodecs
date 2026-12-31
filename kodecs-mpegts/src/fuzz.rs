//! Test support, enabled by the `fuzz` feature: the fuzz target bodies and their seeds.
//!
//! - `mpegts_demux`: a transport stream through [`Demux`](crate::demux::Demux), its tables, PES,
//!   sections and video, as an import reads it.
//! - `mpegts_step`: [`Steps`](crate::step::Steps) judging that stream's clocks and identity.
//! - `mpegts_release_clock`: [`release_clock::Clock`](crate::release_clock::Clock) timing it.
//! - `mpegts_psi`: PAT, PMT and SI sections, and the descriptors they carry.
//! - `mpegts_pes`: one PES or SCTE-35 section, parsed, rebased and packetized.
//! - `mpegts_sections`: packets of any verdict at any offset through
//!   [`Sections`](crate::pes::Sections), and the SCTE-35 splice times read off them.
//! - `mpegts_mux_rate`: [`mux_rate::Meter`](crate::mux_rate::Meter) over PCRs.
//! - `mpegts_video`: [`video::Assembly`](crate::video::Assembly) and its clock over Annex B.
//! - `mpegts_schedule`: [`schedule::Schedule`](crate::schedule::Schedule) laying out units and
//!   tables.
//!
//! Each fails on a panic, on heap or work that outgrows the input ([`allocated`], [`freed`]), or
//! on an output that depends on how the input was cut or loses some of it. The bodies live here
//! rather than in `fuzz/fuzz_targets/` so `tests/fuzz.rs` replays them on stable, and so they can
//! reach crate-private state.
//!
//! It tracks the crate's internals, so it can change in any release. See `fuzz/README.md` for
//! the workflow.
#![cfg_attr(
	not(test),
	expect(
		clippy::unwrap_used,
		clippy::expect_used,
		clippy::panic,
		clippy::indexing_slicing,
		clippy::arithmetic_side_effects,
		reason = "a target reports what it finds by panicking"
	)
)]

mod build;
mod demux;
mod mux_rate;
mod pes;
mod psi;
mod release_clock;
mod schedule;
mod sections;
mod step;
pub(crate) mod usage;
mod video;

use std::fmt::Debug;
use std::hash::{DefaultHasher, Hash, Hasher};

pub use demux::demux;
pub use mux_rate::mux_rate;
pub use pes::pes;
pub use psi::psi;
pub use release_clock::release_clock;
pub use schedule::schedule;
pub use sections::sections;
pub use step::step;
pub use usage::{allocated, freed};
pub use video::video;

/// One fuzz target body: it returns whether the input got past its framing.
pub type Target = fn(&[u8]) -> bool;

/// Every target, keyed by the name of its `fuzz_targets/<name>.rs` shim.
pub const TARGETS: &[(&str, Target)] = &[
	("mpegts_demux", demux),
	("mpegts_mux_rate", mux_rate),
	("mpegts_pes", pes),
	("mpegts_psi", psi),
	("mpegts_release_clock", release_clock),
	("mpegts_schedule", schedule),
	("mpegts_sections", sections),
	("mpegts_step", step),
	("mpegts_video", video),
];

/// One input to start a target from.
pub struct Seed {
	/// The target it feeds, a key of [`TARGETS`].
	pub target: &'static str,
	/// The input, flags included.
	pub data: Vec<u8>,
}

/// The starting corpus: broadcast captures, and streams written to cover what they lack.
pub fn seeds() -> Vec<Seed> {
	let mut seeds = Vec::new();
	for (target, inputs) in [
		("mpegts_demux", demux::seeds()),
		("mpegts_mux_rate", mux_rate::seeds()),
		("mpegts_pes", pes::seeds()),
		("mpegts_psi", psi::seeds()),
		("mpegts_release_clock", release_clock::seeds()),
		("mpegts_schedule", schedule::seeds()),
		("mpegts_sections", sections::seeds()),
		("mpegts_step", step::seeds()),
		("mpegts_video", video::seeds()),
	] {
		seeds.extend(inputs.into_iter().map(|data| Seed { target, data }));
	}
	seeds
}

/// Compact cuts of real streams. `src/fuzz/captures/README.md` says where each is from; they sit
/// under `src/` because the published crate leaves out the nested `fuzz/` package.
const CAPTURES: &[&[u8]] = &[
	include_bytes!("fuzz/captures/kyrion_dirtystart.ts"),
	include_bytes!("fuzz/captures/kyrion_mpeg2av_ac3.ts"),
	include_bytes!("fuzz/captures/gst480i.ts"),
	include_bytes!("fuzz/captures/ac3.ts"),
	include_bytes!("fuzz/captures/opus_5_1.ts"),
	include_bytes!("fuzz/captures/poc-avc.ts"),
	include_bytes!("fuzz/captures/poc-hevc.ts"),
];

/// Reads an input front to back.
struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
	fn u8(&mut self) -> Option<u8> {
		let (&first, rest) = self.0.split_first()?;
		self.0 = rest;
		Some(first)
	}

	fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
		let (first, rest) = self.0.split_first_chunk()?;
		self.0 = rest;
		Some(*first)
	}

	/// Up to `len` bytes, fewer at the end of the input.
	fn take(&mut self, len: usize) -> &'a [u8] {
		let (first, rest) = self.0.split_at(len.min(self.0.len()));
		self.0 = rest;
		first
	}
}

/// A pseudorandom sequence fixed by its seed, so a failing input replays.
struct Rng(u32);

impl Rng {
	fn new(seed: u8) -> Self {
		// Never zero, which xorshift would never leave.
		Self(u32::from(seed) | 0x100)
	}

	/// The next value, by xorshift32.
	fn draw(&mut self) -> usize {
		self.0 ^= self.0 << 13;
		self.0 ^= self.0 >> 17;
		self.0 ^= self.0 << 5;
		self.0 as usize
	}
}

/// Cut `data` into chunks of up to twice `split` bytes, or one whole chunk when it is zero.
fn chunks(split: u8, mut data: &[u8]) -> impl Iterator<Item = &[u8]> {
	let mut rng = Rng::new(split);
	std::iter::from_fn(move || {
		if data.is_empty() {
			return None;
		}
		let len = match split {
			0 => data.len(),
			split => (1 + rng.draw() % (usize::from(split) * 2)).min(data.len()),
		};
		let (chunk, rest) = data.split_at(len);
		data = rest;
		Some(chunk)
	})
}

/// Everything a run produced, in order, kept as a digest so comparing two runs costs no heap that
/// grows with them.
#[derive(Default)]
struct Trace {
	digest: DefaultHasher,
	events: u64,
}

impl Trace {
	fn bytes(&mut self, bytes: &[u8]) {
		bytes.hash(&mut self.digest);
		self.events += 1;
	}

	fn event(&mut self, event: impl Debug) {
		use std::fmt::Write;
		struct Digest<'a>(&'a mut DefaultHasher);
		impl Write for Digest<'_> {
			fn write_str(&mut self, text: &str) -> std::fmt::Result {
				self.0.write(text.as_bytes());
				Ok(())
			}
		}
		write!(Digest(&mut self.digest), "{event:?};").expect("a digest takes every write");
		self.events += 1;
	}

	/// The digest, and how many events went into it.
	fn finish(self) -> (u64, u64) {
		(self.digest.finish(), self.events)
	}
}
