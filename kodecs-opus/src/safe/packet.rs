//! Reading Opus packets (RFC 6716 §3) without decoding them.
//!
//! ```
//! use kodecs_opus::SampleRate;
//! use kodecs_opus::packet::{frame_sizes, samples_per_frame};
//!
//! let packet = [0xf9]; // Two equal-sized 20 ms frames, both empty.
//! let frames = frame_sizes(&packet)?;
//! assert_eq!(frames, [0, 0]);
//! let samples = samples_per_frame(&packet, SampleRate::Hz48000).unwrap() * frames.len();
//! assert_eq!(samples, 1920);
//! # Ok::<(), kodecs_opus::Error>(())
//! ```

// Copyright (c) 2011 Xiph.Org Foundation and Skype Limited, 2024 Arm Limited.

use super::{Error, SampleRate};
use crate::api;

/// Samples per channel in each of `packet`'s frames at `sample_rate`, read from its
/// TOC byte, or `None` for an empty packet.
pub fn samples_per_frame(packet: &[u8], sample_rate: SampleRate) -> Option<usize> {
	Some(api::samples_per_frame(*packet.first()?, sample_rate))
}

/// Whether the first frame of a single-stream packet advertises redundant SILK
/// audio (RFC 6716 §4.2.3). For multistream, call [`super::Decoder::decode_fec`]
/// directly so each stream can recover independently.
pub fn has_lbrr(packet: &[u8]) -> Result<bool, Error> {
	api::has_lbrr(packet).ok_or(Error::InvalidPacket)
}

/// The coded size in bytes of each of `packet`'s frames, its padding parsed off.
pub fn frame_sizes(packet: &[u8]) -> Result<Vec<usize>, Error> {
	let layout = api::parse(packet, false).ok_or(Error::InvalidPacket)?;
	Ok(layout.sizes[..layout.count].iter().map(|&size| size.into()).collect())
}

#[cfg(test)]
mod test;
