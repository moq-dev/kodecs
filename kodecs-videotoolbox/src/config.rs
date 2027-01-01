use crate::Error;
use std::num::NonZeroU32;

/// Bitstream syntax.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Codec {
	/// AVC.
	H264,
	/// HEVC.
	H265,
}

/// The profile selects the codec. VideoToolbox chooses the level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Profile {
	/// AVC Baseline.
	H264Baseline,
	/// AVC Main.
	H264Main,
	/// AVC High.
	H264High,
	/// HEVC Main.
	H265Main,
}

impl Profile {
	/// Syntax of the encoded pictures.
	pub fn codec(self) -> Codec {
		match self {
			Self::H264Baseline | Self::H264Main | Self::H264High => Codec::H264,
			Self::H265Main => Codec::H265,
		}
	}
}

/// Color primaries written into the bitstream.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Primaries {
	/// SMPTE C.
	Smpte170m,
	/// EBU 3213.
	Bt470bg,
	/// ITU-R BT.709.
	#[default]
	Bt709,
	/// ITU-R BT.2020.
	Bt2020,
}

/// Transfer function.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Transfer {
	/// ITU-R BT.709.
	#[default]
	Bt709,
	/// SMPTE ST 2084.
	Pq,
	/// Hybrid log-gamma.
	Hlg,
}

/// YCbCr matrix.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Matrix {
	/// ITU-R BT.601.
	Bt601,
	/// ITU-R BT.709.
	#[default]
	Bt709,
	/// ITU-R BT.2020.
	Bt2020,
}

/// Quantization range of the input samples.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Range {
	/// Video range (luma 16–235).
	#[default]
	Video,
	/// Full range (luma 0–255).
	Full,
}

/// Encoder color metadata. Defaults to video-range BT.709.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Color {
	/// RGB primaries.
	pub primaries: Primaries,
	/// Opto-electronic transfer function.
	pub transfer: Transfer,
	/// YCbCr matrix coefficients.
	pub matrix: Matrix,
	/// Must agree with the source pixel buffer.
	pub range: Range,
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
}

/// How the encoder responds to a scene it cannot code at the target rate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrameDrops {
	/// Apply DataRateLimits. A dropped frame produces Ok(None).
	#[default]
	Allowed,
	/// Set only the average. Complex scenes may exceed the target.
	Never,
}

/// Target rate and optional bounds on the 8-bit quantizer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct RateControl {
	/// Average bits per second.
	pub bitrate: NonZeroU32,
	/// Whether to apply burst limits.
	pub frame_drops: FrameDrops,
	/// Finest QP. None uses the codec's tuned floor if supported.
	pub min_qp: Option<u8>,
	/// Coarsest QP. None leaves the ceiling unset.
	pub max_qp: Option<u8>,
}

impl RateControl {
	/// Request an average plus burst limits and the tuned QP floor.
	pub fn new(bitrate: NonZeroU32) -> Self {
		Self {
			bitrate,
			frame_drops: FrameDrops::Allowed,
			min_qp: None,
			max_qp: None,
		}
	}
}

/// Encoder request. One frame lasts denominator / numerator seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Config {
	/// Output profile and codec.
	pub profile: Profile,
	/// Visible luma columns.
	pub width: NonZeroU32,
	/// Visible luma rows.
	pub height: NonZeroU32,
	/// Frames per second.
	pub framerate: FrameRate,
	/// Input colorimetry.
	pub color: Color,
	/// Average rate, drops and quantizer policy.
	pub rate: RateControl,
}

impl Config {
	/// Configure a real-time encoder with no picture reordering.
	pub fn new(
		profile: Profile,
		width: NonZeroU32,
		height: NonZeroU32,
		framerate: FrameRate,
		bitrate: NonZeroU32,
	) -> Result<Self, Error> {
		let config = Self {
			profile,
			width,
			height,
			framerate,
			color: Color::default(),
			rate: RateControl::new(bitrate),
		};
		config.validate()?;
		Ok(config)
	}

	/// Validate dimensions, CMTime scale, bitrate and QP bounds before opening.
	pub fn validate(&self) -> Result<(), Error> {
		frame_len(self.width.get() as usize, self.height.get() as usize)?;
		if self.framerate.numerator.get() > i32::MAX as u32 {
			return Err(Error::FrameRate);
		}
		if self.rate.bitrate.get() > i32::MAX as u32 {
			return Err(Error::Bitrate);
		}
		let min = self.rate.min_qp.unwrap_or(0);
		let max = self.rate.max_qp.unwrap_or(51);
		if max > 51 || min > max {
			return Err(Error::Quantizer);
		}
		Ok(())
	}

	/// Resolve supported controls. An unsupported ceiling cannot lower the floor.
	pub fn resolve(&self, supports_min: bool, supports_max: bool) -> Result<Applied, Error> {
		self.validate()?;
		let max_qp = self.rate.max_qp.filter(|_| supports_max);
		// moq-video's M4 720p30 talking-head tests: coarsest floor at VMAF >= 95.
		let tuned = match self.profile.codec() {
			Codec::H264 => 25,
			Codec::H265 => 23,
		};
		let floor = self.rate.min_qp.unwrap_or(tuned.min(max_qp.unwrap_or(51)));
		Ok(Applied {
			rate: RateControl {
				min_qp: supports_min.then_some(floor),
				max_qp,
				..self.rate
			},
			framerate: self.framerate,
		})
	}
}

/// Resolved controls. On a live encoder these were accepted by VideoToolbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Applied {
	/// Unsupported QP bounds are absent.
	pub rate: RateControl,
	framerate: FrameRate,
}

impl Applied {
	/// DataRateLimits as (bytes, seconds) pairs, omitted for FrameDrops::Never.
	pub fn limits(&self) -> Option<[(f64, f64); 2]> {
		if self.rate.frame_drops == FrameDrops::Never {
			return None;
		}
		// In moq-video's M4 cut test the one-second window alone dropped 20 HEVC
		// frames after a still scene. Adding a five-frame window kept every frame.
		let FrameRate { numerator, denominator } = self.framerate;
		let burst = 5.0 * f64::from(denominator.get()) / f64::from(numerator.get());
		Some([burst, 1.0].map(|seconds| (f64::from(self.rate.bitrate.get()) * seconds / 8.0, seconds)))
	}
}

pub(crate) fn frame_len(width: usize, height: usize) -> Result<usize, Error> {
	if [width, height]
		.into_iter()
		.any(|n| n == 0 || n > i32::MAX as usize || n % 2 != 0)
	{
		return Err(Error::Dimensions);
	}
	width
		.checked_mul(height)
		.and_then(|y| y.checked_add(y / 2))
		.filter(|&len| len <= isize::MAX as usize)
		.ok_or(Error::Dimensions)
}
