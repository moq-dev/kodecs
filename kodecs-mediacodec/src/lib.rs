//! Typed Android MediaCodec H.264 and H.265 hardware video.
//!
//! [`encode::Encoder`] and [`decode::Decoder`] are thin Android NDK shells around
//! a sans-IO core that tracks codec silence, keyframe requests, timestamps, and
//! Annex-B parameter sets, and is tested on every host. On another target their
//! constructors return [`Error::Unsupported`].
//!
//! Building and decoding require Android API level 28 or later. Encoding also
//! requires a codec that reports `stride` and `slice-height` on its input format.
//! Stock Codec2 encoders on Android 10 and 11 (API levels 29 and 30) omit them, so
//! [`encode::Encoder::new`] returns [`Error::Codec`] rather than guessing the layout.
//!
//! Encoded and decoded timestamps are integer microseconds, and encoded access
//! units use Annex-B start codes.
//!
//! Android delivers finished work on the process's binder threads. Every app has
//! them, but a native executable, such as one run from `adb shell`, must call
//! `ABinderProcess_startThreadPool` from `libbinder_ndk.so` itself. Without them a
//! codec takes a few pictures and then fails with [`Error::Stuck`].

#![warn(missing_docs)]
#![warn(unnameable_types)]

use std::fmt;
use std::num::NonZeroU32;
use std::time::Duration;

/// H.264 or H.265 video.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Codec {
	/// AVC / H.264.
	H264,
	/// HEVC / H.265.
	H265,
}

impl Codec {
	/// The MIME type used by Android MediaCodec.
	pub const fn mime(self) -> &'static str {
		match self {
			Self::H264 => "video/avc",
			Self::H265 => "video/hevc",
		}
	}
}

/// A non-negative presentation timestamp in microseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(u64);

impl Timestamp {
	/// The zero timestamp.
	pub const ZERO: Self = Self(0);

	/// Creates a timestamp in integer microseconds.
	pub const fn from_micros(micros: u64) -> Self {
		Self(micros)
	}

	/// Returns the timestamp in integer microseconds.
	pub const fn as_micros(self) -> u64 {
		self.0
	}

	/// Returns the timestamp as a [`Duration`].
	pub const fn as_duration(self) -> Duration {
		Duration::from_micros(self.0)
	}
}

/// A reduced rational frame rate. Both parts are guaranteed non-zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FrameRate {
	numerator: NonZeroU32,
	denominator: NonZeroU32,
}

impl FrameRate {
	/// Reduces `numerator / denominator` frames per second, so equal rates compare equal.
	pub const fn new(numerator: NonZeroU32, denominator: NonZeroU32) -> Self {
		let (mut divisor, mut rest) = (numerator.get(), denominator.get());
		while rest != 0 {
			(divisor, rest) = (rest, divisor % rest);
		}
		match (
			NonZeroU32::new(numerator.get() / divisor),
			NonZeroU32::new(denominator.get() / divisor),
		) {
			(Some(numerator), Some(denominator)) => Self { numerator, denominator },
			_ => unreachable!(),
		}
	}

	/// The numerator.
	pub const fn numerator(self) -> NonZeroU32 {
		self.numerator
	}

	/// The denominator.
	pub const fn denominator(self) -> NonZeroU32 {
		self.denominator
	}

	/// Returns the rate in frames per second.
	pub fn as_f64(self) -> f64 {
		f64::from(self.numerator.get()) / f64::from(self.denominator.get())
	}
}

/// Matrix coefficients used by the stream's color metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Matrix {
	/// ITU-R BT.601.
	Bt601,
	/// ITU-R BT.709.
	Bt709,
	/// ITU-R BT.2020 non-constant luminance.
	Bt2020,
}

/// RGB primaries used by the stream's color metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Primaries {
	/// SMPTE 170M / BT.601 NTSC.
	Smpte170m,
	/// BT.470 BG / BT.601 PAL.
	Bt470bg,
	/// BT.709.
	Bt709,
	/// BT.2020.
	Bt2020,
}

/// Transfer function used by the stream's color metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Transfer {
	/// BT.709 SDR video.
	Bt709,
	/// SMPTE ST 2084 perceptual quantizer.
	Pq,
	/// Hybrid log gamma.
	Hlg,
}

/// Luma range used by the stream's color metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Range {
	/// Video-range (limited) values.
	Limited,
	/// Full-range values.
	Full,
}

/// Color metadata passed to the Android encoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Color {
	/// RGB primaries.
	pub primaries: Primaries,
	/// Matrix coefficients.
	pub matrix: Matrix,
	/// Transfer function.
	pub transfer: Transfer,
	/// Luma range.
	pub range: Range,
}

impl Default for Color {
	fn default() -> Self {
		Self {
			primaries: Primaries::Bt709,
			matrix: Matrix::Bt709,
			transfer: Transfer::Bt709,
			range: Range::Limited,
		}
	}
}

/// Shared encoder and decoder configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Config {
	/// Codec to open.
	pub codec: Codec,
	/// Coded width in pixels.
	pub width: NonZeroU32,
	/// Coded height in pixels.
	pub height: NonZeroU32,
	/// Input and output frame rate.
	pub framerate: FrameRate,
	/// Target encoder bitrate in bits per second. Decoders ignore it.
	pub bitrate: NonZeroU32,
	/// Color metadata the encoder writes into the bitstream. Decoders ignore it.
	pub color: Color,
	/// Longest time between the encoder's own keyframes, on top of requested cuts.
	/// Zero makes every picture a keyframe. Decoders ignore it.
	pub keyframe_interval: Duration,
}

impl Config {
	/// Creates a configuration with BT.709 limited-range color metadata and a
	/// keyframe at least every two seconds.
	pub const fn new(
		codec: Codec,
		width: NonZeroU32,
		height: NonZeroU32,
		framerate: FrameRate,
		bitrate: NonZeroU32,
	) -> Self {
		Self {
			codec,
			width,
			height,
			framerate,
			bitrate,
			color: Color {
				primaries: Primaries::Bt709,
				matrix: Matrix::Bt709,
				transfer: Transfer::Bt709,
				range: Range::Limited,
			},
			keyframe_interval: Duration::from_secs(2),
		}
	}

	/// Replaces the color metadata.
	pub const fn with_color(mut self, color: Color) -> Self {
		self.color = color;
		self
	}

	/// Replaces the encoder's keyframe interval.
	pub const fn with_keyframe_interval(mut self, interval: Duration) -> Self {
		self.keyframe_interval = interval;
		self
	}
}

/// An encoded Annex-B access unit returned by an Android encoder.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct EncodedFrame {
	/// Source presentation timestamp.
	pub timestamp: Timestamp,
	/// Annex-B access unit bytes.
	pub data: bytes::Bytes,
	/// Whether the access unit is an IDR/keyframe.
	pub keyframe: bool,
}

/// A decoded picture copied to packed I420.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct DecodedFrame {
	/// Presentation timestamp copied from the input access unit.
	pub timestamp: Timestamp,
	/// Visible width in pixels, always even.
	pub width: NonZeroU32,
	/// Visible height in pixels, always even.
	pub height: NonZeroU32,
	/// The Y, U, and V planes in order, 8 bits per sample and without row padding.
	pub data: bytes::Bytes,
}

/// Errors returned by configuration, state, and Android device operations.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
	/// A configuration or frame violates a typed invariant.
	InvalidConfig(String),
	/// The requested codec or surface mode is outside this crate's scope.
	Unsupported(&'static str),
	/// Android or a device codec rejected an operation.
	Codec(String),
	/// The codec stayed silent for the complete silence budget.
	Stuck(Duration),
	/// Every decoder output slot is held by a frame. Receive and drop frames, then
	/// retry the call, which had no effect.
	Full,
}

impl fmt::Display for Error {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::InvalidConfig(message) => write!(f, "invalid MediaCodec configuration: {message}"),
			Self::Unsupported(message) => write!(f, "unsupported MediaCodec operation: {message}"),
			Self::Codec(message) => write!(f, "MediaCodec operation failed: {message}"),
			Self::Stuck(limit) => write!(f, "MediaCodec stayed silent for {limit:?}"),
			Self::Full => write!(f, "every decoder output slot is held by a frame"),
		}
	}
}

impl std::error::Error for Error {}

pub mod decode;
pub mod encode;

#[cfg(any(test, fuzzing))]
#[doc(hidden)]
pub mod fuzz;

#[cfg(any(target_os = "android", test, fuzzing))]
mod picture;
#[cfg(any(target_os = "android", test, fuzzing))]
mod state;

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
use android as platform;

#[cfg(not(target_os = "android"))]
mod unsupported;
#[cfg(not(target_os = "android"))]
use unsupported as platform;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

#[cfg(test)]
mod test;
