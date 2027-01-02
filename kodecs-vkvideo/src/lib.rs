//! Runtime-loaded Vulkan Video H.264 and H.265 encoding and decoding. [H.265](Codec::H265) encoding requires a verified GPU and driver.
//!
//! Use [`Device::open_for`] and a [`Decoder`] per stream to decode Annex B into cropped NV12.
//! A device can encode and decode different codecs at the same time.
//!
//! Open a [`Device`], then an [`Encoder`] on it for each stream. Frames come from CPU NV12 planes,
//! or on Unix from an RGBA or BGRA image another Vulkan device or DMA-BUF producer exported.
//!
//! ```no_run
//! use kodecs_vkvideo::{Codec, Config, Device, DeviceSelect, Encoder, FrameRate, Nv12Frame, RateControl};
//! use std::num::{NonZeroU32, NonZeroU64};
//!
//! # fn main() -> Result<(), kodecs_vkvideo::Error> {
//! let n = |value| NonZeroU32::new(value).unwrap();
//! let device = Device::open(&DeviceSelect::Auto, &[Codec::H264])?;
//! let config = Config::new(
//!     Codec::H264,
//!     n(1280),
//!     n(720),
//!     FrameRate::new(n(30), n(1)),
//!     RateControl::cbr(NonZeroU64::new(3_000_000).unwrap()),
//! )?;
//! let mut encoder = Encoder::new(&device, config)?;
//! let pixels = vec![128; 1280 * 720 * 3 / 2];
//! let frame = encoder.encode_nv12(Nv12Frame::packed(&pixels, 1280, 720)?, 0, false)?;
//! assert!(frame.keyframe);
//! # Ok(())
//! # }
//! ```
#![warn(missing_docs)]
#![deny(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]

include!(concat!(env!("OUT_DIR"), "/modules.rs"));

#[expect(unsafe_code, reason = "zeroes Standard Video structures")]
mod codec;
mod color;
mod config;
#[expect(unsafe_code, reason = "Vulkan calls")]
mod convert;
#[expect(unsafe_code, reason = "Vulkan decode commands and Standard Video bindings")]
mod decode;
#[expect(unsafe_code, reason = "Vulkan calls")]
mod device;
pub use decode::{DecodedFrame, Decoder};
#[expect(unsafe_code, reason = "Vulkan calls")]
mod encoder;
#[cfg(unix)]
#[expect(unsafe_code, reason = "Vulkan calls")]
mod import;
mod input;
#[expect(unsafe_code, reason = "Vulkan calls")]
mod resources;
#[expect(unsafe_code, reason = "Vulkan calls")]
mod session;

pub use codec::{Level, MAX_GOP};
pub use color::{Color, Matrix, Primaries, Transfer};
pub use config::{Applied, Codec, Config, DeviceSelect, FrameRate, Qp, RateControl};
pub use device::Device;
pub use encoder::{EncodedFrame, Encoder};
#[cfg(unix)]
pub use import::{DmaBufPlane, ExternalImageDesc, ExternalMemory, ImportedImage, PixelFormat, Timeline};
pub use input::Nv12Frame;

/// An error from configuration, Vulkan setup, or a video submission.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
	/// The input, the driver, or a device capability is outside this crate's supported scope.
	#[error("unsupported Vulkan Video operation: {0}")]
	Unsupported(String),
	/// A Vulkan operation failed.
	#[error("Vulkan could not {operation}: {}", ash::vk::Result::from_raw(*.code))]
	Vulkan {
		/// What was attempted.
		operation: &'static str,
		/// The `VkResult` code.
		code: i32,
	},
	/// The driver reported a failed encode query.
	#[error("Vulkan encode query failed with status {status}")]
	EncodeStatus {
		/// The `VkQueryResultStatusKHR` value.
		status: i32,
	},
	/// The driver reported an unsuccessful decode operation.
	#[error("Vulkan decode query failed with status {status}")]
	DecodeStatus {
		/// The `VkQueryResultStatusKHR` value.
		status: i32,
	},
	/// An access unit or one of its references is invalid.
	#[error("invalid access unit: {0}")]
	Bitstream(String),
	/// Couldn't allocate host memory.
	#[error("reserve host memory: {0}")]
	Allocation(#[from] std::collections::TryReserveError),
	/// Couldn't allocate host memory in the codec core.
	#[error("out of memory")]
	OutOfMemory,
	/// A frame does not satisfy the configured dimensions, strides, or handoff.
	#[error("invalid frame: {0}")]
	InvalidFrame(String),
	/// A parameter set or slice header could not be written, or the driver changed what it means.
	#[error("codec headers: {0}")]
	Headers(String),
	/// Submitted frames must be taken with [`Encoder::receive`] first.
	#[error("receive the submitted frames first")]
	QueueFull,
	/// An earlier picture failed, so later ones have no reference. Open a new encoder.
	#[error("an earlier picture failed; open a new encoder")]
	Failed,
}

fn unsupported(message: impl Into<String>) -> Error {
	Error::Unsupported(message.into())
}

fn vk_error(operation: &'static str, result: ash::vk::Result) -> Error {
	Error::Vulkan {
		operation,
		code: result.as_raw(),
	}
}

fn check<T>(operation: &'static str, result: Result<T, ash::vk::Result>) -> Result<T, Error> {
	result.map_err(|error| vk_error(operation, error))
}

#[cfg(any(test, feature = "fuzz"))]
#[doc(hidden)]
#[expect(unsafe_code, reason = "reads the bytes a copy wrote")]
pub mod fuzz;
#[cfg(all(any(test, feature = "fuzz"), unix))]
#[expect(unsafe_code, reason = "stands in for the Vulkan driver")]
mod mock;
#[cfg(test)]
#[expect(unsafe_code, reason = "reads what the crate hands the driver")]
mod test;
