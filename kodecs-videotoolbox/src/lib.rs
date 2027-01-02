#![doc = include_str!("../README.md")]
#![warn(missing_docs)]
#![deny(unsafe_code)]

include!(concat!(env!("OUT_DIR"), "/modules.rs"));

mod config;
mod framing;
#[cfg(any(test, feature = "fuzz"))]
#[doc(hidden)]
pub mod fuzz;
#[cfg(any(test, feature = "fuzz", target_vendor = "apple"))]
mod order;
#[cfg(any(test, feature = "fuzz", target_vendor = "apple"))]
mod sink;
#[cfg(any(test, feature = "fuzz", target_vendor = "apple"))]
mod stream;

pub use config::*;
pub use framing::{AccessUnit, EncodedFrame, ParameterSets};

#[cfg(target_vendor = "apple")]
#[expect(unsafe_code, reason = "private Core Foundation and VideoToolbox boundary")]
mod apple;
#[cfg(target_vendor = "apple")]
pub use apple::{DecodedFrame, Decoder, Encoder, PixelBuffer};

#[cfg(test)]
mod test;

/// Failures from validation, sample conversion or the hardware session.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
	/// Expected positive even dimensions representable by Core Video and VideoToolbox.
	#[error("invalid 4:2:0 dimensions")]
	Dimensions,
	/// The frame rate cannot be represented by a positive CMTime duration.
	#[error("invalid frame rate")]
	FrameRate,
	/// AverageBitRate requires a positive signed 32-bit integer.
	#[error("invalid bitrate")]
	Bitrate,
	/// Quantizers must be ordered within the AVC/HEVC 8-bit range.
	#[error("expected 0 <= min QP <= max QP <= 51")]
	Quantizer,
	/// A plane, format, range or byte count does not match the expected NV12 or I420 layout.
	#[error("invalid pixel buffer layout or range")]
	Layout,
	/// Malformed or unsupported video data.
	#[error("invalid access unit: {0}")]
	Bitstream(&'static str),
	/// The framework returned a failing OSStatus or CVReturn.
	#[error("{0} failed with status {1}")]
	Platform(&'static str, i32),
	/// A successful framework call did not return the promised value.
	#[error("unexpected result from {0}")]
	Output(&'static str),
	/// The session did not confirm hardware acceleration.
	#[error("hardware acceleration unavailable")]
	Hardware,
	/// The encoder dropped a frame despite the requested policy.
	#[error("unexpected frame drop")]
	Dropped,
	/// The submission was not consumed. Receive output to make room.
	#[error("pipeline full")]
	Full,
	/// The decoder already has an active session or queued pictures.
	#[error("decoder already active")]
	Active,
	/// An error closed the encoder, which must be reopened.
	#[error("reopen the session after an error")]
	Closed,
	/// A portable buffer or the codec parser could not allocate memory.
	#[error("out of memory")]
	OutOfMemory,
}
