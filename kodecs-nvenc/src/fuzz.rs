//! Test support, enabled by the `fuzz` feature: the fuzz target bodies and their seeds.
//!
//! `nvdec_h264`, `nvdec_h265`, and `nvdec_av1` run [`decode::Decoder`](crate::decode::Decoder), and
//! `nvenc_session` runs [`encode::Encoder`](crate::encode::Encoder), on the scripted drivers in the
//! `mock.rs` files, so no GPU or NVIDIA library is needed. NVDEC parses the bitstream inside the
//! driver, so an input is not one: it scripts the callbacks the driver makes and the calls the caller
//! does, in any order, with any of the driver's calls failing.
//!
//! The scripted drivers check every call against the objects they handed out. The bodies predict what
//! each call returns with a model of their own, and check that nothing is left at the end.
//!
//! The bodies live here rather than in `fuzz/fuzz_targets/` so the tests replay them on stable, and so
//! they can reach the scripted drivers. It tracks the crate's internals, so it can change in any
//! release. See `fuzz/README.md` for the workflow.

use crate::{decode, encode};

/// One fuzz target.
pub struct Target {
	/// The name of its `fuzz_targets/<name>.rs` shim.
	pub name: &'static str,
	/// Its body, which returns how many pictures came out.
	pub run: fn(&[u8]) -> usize,
	/// Named inputs to start it from.
	pub seeds: &'static [(&'static str, &'static [u8])],
}

/// Every target.
pub const TARGETS: &[Target] = &[
	Target {
		name: "nvdec_h264",
		run: nvdec_h264,
		seeds: decode::fuzz::SEEDS,
	},
	Target {
		name: "nvdec_h265",
		run: nvdec_h265,
		seeds: decode::fuzz::SEEDS,
	},
	Target {
		name: "nvdec_av1",
		run: nvdec_av1,
		seeds: decode::fuzz::AV1_SEEDS,
	},
	Target {
		name: "nvenc_session",
		run: nvenc_session,
		seeds: encode::fuzz::SEEDS,
	},
];

/// H.264 streams decoded on the scripted driver.
pub fn nvdec_h264(data: &[u8]) -> usize {
	decode::fuzz::run(decode::Codec::H264, data)
}

/// H.265 streams decoded on the scripted driver.
pub fn nvdec_h265(data: &[u8]) -> usize {
	decode::fuzz::run(decode::Codec::H265, data)
}

/// AV1 streams decoded on the scripted driver.
pub fn nvdec_av1(data: &[u8]) -> usize {
	decode::fuzz::run(decode::Codec::Av1, data)
}

/// Encoders sharing buffers on the scripted driver.
pub fn nvenc_session(data: &[u8]) -> usize {
	encode::fuzz::run(data)
}

/// The rest of an input, read a byte at a time. Past its end every byte is zero.
pub(crate) struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
	pub(crate) fn new(data: &'a [u8]) -> Self {
		Self(data)
	}

	pub(crate) fn next(&mut self) -> Option<u8> {
		let (&byte, rest) = self.0.split_first()?;
		self.0 = rest;
		Some(byte)
	}

	pub(crate) fn byte(&mut self) -> u8 {
		self.next().unwrap_or(0)
	}

	pub(crate) fn rest(&self) -> &'a [u8] {
		self.0
	}
}

#[cfg(test)]
mod test;
