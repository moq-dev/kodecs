//! H.264 and H.265 hardware video through Windows Media Foundation.
//!
//! On Windows, `Encoder` turns NV12 pictures, from memory or Direct3D 11
//! textures, into Annex B access units, and `Decoder` turns access units into
//! Direct3D 11 textures. Both block, and both stay on the thread that opened
//! them. Other targets get only the configuration types.
#![warn(missing_docs)]
#![deny(unsafe_code)]

use std::num::NonZeroU32;

#[cfg(any(test, feature = "fuzz"))]
#[doc(hidden)]
pub mod fuzz;
#[cfg(target_os = "windows")]
#[expect(unsafe_code, reason = "COM and Direct3D 11 calls are confined to this module")]
mod mf;
// Only Windows calls these, and every host tests them.
#[cfg(any(target_os = "windows", test, feature = "fuzz"))]
#[cfg_attr(
	not(any(target_os = "windows", test)),
	expect(dead_code, reason = "the fuzz target drives only part of it")
)]
mod policy;
#[cfg(target_os = "windows")]
pub use mf::{DecodedFrame, Decoder, Encoder, Texture};

#[cfg(test)]
mod test;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

/// Elementary stream format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Codec {
	/// AVC.
	H264,
	/// HEVC.
	H265,
}

/// Progressive 8-bit 4:2:0 encoder profile. The profile selects the codec.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Profile {
	/// AVC Main.
	H264Main,
	/// AVC High.
	H264High,
	/// HEVC Main.
	H265Main,
}

impl Profile {
	/// Elementary stream produced by this profile.
	pub fn codec(self) -> Codec {
		match self {
			Self::H264Main | Self::H264High => Codec::H264,
			Self::H265Main => Codec::H265,
		}
	}
}

/// YUV primaries, transfer and matrix requested on both media types.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Color {
	/// BT.709 primaries, transfer and matrix.
	#[default]
	Bt709,
	/// SMPTE 170M primaries, BT.709 transfer and BT.601 matrix.
	Smpte170m,
}

/// Mean and peak both target the configured bitrate in bits per second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RateControl {
	/// Peak-constrained VBR where the MFT lists it, otherwise CBR. Opening fails if
	/// the MFT lists its modes and neither is one.
	Capped(NonZeroU32),
	/// CBR. Opening fails if the MFT lists its modes and CBR is not one.
	Constant(NonZeroU32),
}

/// Mode accepted by the encoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Mode {
	/// Peak-constrained VBR with equal mean and peak.
	PeakConstrainedVbr,
	/// Constant bitrate.
	Cbr,
}

/// Controls the MFT accepted. Drivers may still drop frames or overshoot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Applied {
	/// Selected mode.
	pub mode: Mode,
	/// Mean bitrate in bits per second.
	pub bitrate: NonZeroU32,
	/// Rate control buffer in bytes: three frames of the bitrate at open, or of the
	/// last change of bitrate if the MFT can resize it while encoding. Intel's MFTs
	/// fail on a small buffer, so theirs holds at least 2,000 bytes in H.264 and three
	/// quarters of a byte per pixel in H.265. `None` if the MFT keeps its own.
	pub buffer: Option<NonZeroU32>,
	/// The requested minimum QP. `None` if unset or the MFT has no such control.
	pub min_qp: Option<u8>,
	/// The requested maximum QP. `None` if unset or the MFT has no such control.
	pub max_qp: Option<u8>,
}

/// Frames per second, as the fraction `numerator / denominator`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FrameRate {
	/// Frames in `denominator` seconds, such as 30000.
	pub numerator: NonZeroU32,
	/// Seconds in which `numerator` frames pass, such as 1001.
	pub denominator: NonZeroU32,
}

impl FrameRate {
	/// `numerator / denominator` frames per second.
	pub const fn new(numerator: NonZeroU32, denominator: NonZeroU32) -> Self {
		Self { numerator, denominator }
	}

	/// Start of frame `index` in Media Foundation's 100 ns ticks, rounding down
	/// after scaling so fractional rates do not drift.
	fn timestamp(self, index: u64) -> Result<i64, Error> {
		let ticks = 10_000_000 * u128::from(self.denominator.get());
		if ticks < u128::from(self.numerator.get()) {
			return Err(Error::Invalid("frame duration below one tick"));
		}
		i64::try_from(ticks * u128::from(index) / u128::from(self.numerator.get()))
			.map_err(|_| Error::Invalid("timestamp overflow"))
	}
}

/// Encoder settings. Validate before opening to catch device-independent errors.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct Config {
	/// Visible width in pixels.
	pub width: NonZeroU32,
	/// Visible height in pixels.
	pub height: NonZeroU32,
	/// Frames per second.
	pub framerate: FrameRate,
	/// Codec and profile.
	pub profile: Profile,
	/// Bitrate and mode selection.
	pub rate_control: RateControl,
	/// Colorimetry requested from the MFT. The driver may omit VUI signaling.
	pub color: Color,
	/// Full nominal range instead of studio range.
	pub full_range: bool,
	/// Frames between keyframes. `None` keeps the MFT's own interval.
	pub gop: Option<NonZeroU32>,
	/// Finest quantizer to request, if the driver supports a floor.
	pub min_qp: Option<u8>,
	/// Coarsest quantizer to request, if the driver supports a ceiling.
	pub max_qp: Option<u8>,
}

impl Config {
	/// Limited-range BT.709, with the MFT's own keyframe interval and QP bounds.
	pub fn new(
		profile: Profile,
		width: NonZeroU32,
		height: NonZeroU32,
		framerate: FrameRate,
		rate_control: RateControl,
	) -> Self {
		Self {
			width,
			height,
			framerate,
			profile,
			rate_control,
			color: Color::default(),
			full_range: false,
			gop: None,
			min_qp: None,
			max_qp: None,
		}
	}

	/// Check the NV12 layout, sample clock and 8-bit AVC/HEVC QP domain.
	pub fn validate(&self) -> Result<(), Error> {
		nv12_len(self.width.get(), self.height.get())?;
		self.framerate.timestamp(1)?;
		if [self.min_qp, self.max_qp].into_iter().flatten().any(|qp| qp > 51)
			|| matches!((self.min_qp, self.max_qp), (Some(min), Some(max)) if min > max)
		{
			return Err(Error::Invalid("expected ordered QP bounds in 0..=51"));
		}
		Ok(())
	}
}

fn nv12_len(width: u32, height: u32) -> Result<usize, Error> {
	if width == 0 || height == 0 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
		return Err(Error::Invalid("NV12 requires positive even dimensions"));
	}
	// MFCreateMemoryBuffer takes a DWORD. Rust slices also fit in isize.
	width
		.checked_mul(
			height
				.checked_add(height / 2)
				.ok_or(Error::Invalid("NV12 frame too large"))?,
		)
		.filter(|&n| n as usize <= isize::MAX as usize)
		.map(|n| n as usize)
		.ok_or(Error::Invalid("NV12 frame too large"))
}

/// Bytes from the start of an NV12 picture to the end of its last row, whose
/// padding may be missing. At most `isize::MAX`, so a slice or offset can span it.
fn nv12_extent(width: u32, height: u32, stride: usize) -> Result<usize, Error> {
	let packed = nv12_len(width, height)?;
	let width = width as usize;
	if stride < width {
		return Err(Error::Invalid("NV12 stride below the width"));
	}
	stride
		.checked_mul(packed / width - 1)
		.and_then(|len| len.checked_add(width))
		.filter(|&len| len <= isize::MAX as usize)
		.ok_or(Error::Invalid("NV12 frame too large"))
}

/// A borrowed NV12 picture: `height` rows of Y, then `height / 2` rows of
/// interleaved UV, each `stride` bytes apart. The last row may omit its padding.
#[derive(Clone, Copy, Debug)]
pub struct Nv12Frame<'a> {
	/// Width in pixels.
	pub width: NonZeroU32,
	/// Height in pixels.
	pub height: NonZeroU32,
	/// Bytes between rows in both planes.
	pub stride: usize,
	/// Y and UV bytes.
	pub data: &'a [u8],
}

impl Nv12Frame<'_> {
	/// Check that the size is even and every row fits the data.
	pub fn validate(self) -> Result<(), Error> {
		if self.data.len() < nv12_extent(self.width.get(), self.height.get(), self.stride)? {
			return Err(Error::Invalid("NV12 rows do not fit the supplied buffer"));
		}
		Ok(())
	}
}

/// One encoded picture.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct EncodedFrame {
	/// The timestamp the frame was submitted with.
	pub timestamp: u64,
	/// One Annex B access unit.
	pub payload: bytes::Bytes,
	/// Whether the access unit holds an IDR or, in H.265, any IRAP picture.
	pub keyframe: bool,
}

/// Configuration, stream or driver failure.
#[derive(Debug, Clone, Copy, thiserror::Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
	/// Invalid configuration, frame or framing.
	#[error("{0}")]
	Invalid(&'static str),
	/// Missing codec or unsupported driver capability.
	#[error("{0}")]
	Unsupported(&'static str),
	/// The transform violated its streaming or buffer contract.
	#[error("{0}")]
	Driver(&'static str),
	/// Failure returned by Windows, including the signed HRESULT.
	#[error("{operation} failed ({code:#010x})")]
	Windows {
		/// Failing call.
		operation: &'static str,
		/// Windows HRESULT.
		code: i32,
	},
	/// A previous stream operation failed. Open a new session.
	#[error("codec session ended")]
	Ended,
}
