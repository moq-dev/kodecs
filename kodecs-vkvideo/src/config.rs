#![forbid(unsafe_code)]
use crate::{Color, Error, Level, api, unsupported};
use std::num::{NonZeroU32, NonZeroU64, NonZeroUsize};

/// Video codec supported by Vulkan Video.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Codec {
	/// H.264/AVC. Encodes Main and decodes progressive 8-bit 4:2:0 through High.
	H264,
	/// H.265/HEVC Main profile. Encoder transform depths are verified only on AMD RX 9070 (1002:7550)
	/// with Mesa RADV 26.3.2, and accepted there from that version on.
	H265,
}

impl Codec {
	pub(crate) fn to_core(self) -> api::Codec {
		match self {
			Self::H264 => api::Codec::H264,
			Self::H265 => api::Codec::H265,
		}
	}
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
/// Quantizer bounds, within 0..=51.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Qp {
	min: u8,
	max: u8,
}
impl Qp {
	/// Creates validated QP bounds.
	///
	/// # Errors
	///
	/// [`Error::Unsupported`] if `min` exceeds `max`, or `max` exceeds 51.
	pub fn new(min: u8, max: u8) -> Result<Self, Error> {
		if !api::validate_qp(min, max) {
			return Err(unsupported("QP range must be 0..=51 with min <= max"));
		}
		Ok(Self { min, max })
	}
	/// The least QP.
	pub const fn min(self) -> u8 {
		self.min
	}
	/// The greatest QP.
	pub const fn max(self) -> u8 {
		self.max
	}
}
/// Constant-bitrate control.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RateControl {
	/// Target bitrate in bits per second.
	pub bitrate: NonZeroU64,
	/// Quantizer bounds, or `None` for all the device supports.
	pub qp: Option<Qp>,
}
impl RateControl {
	/// Constant bitrate with every QP the device supports.
	pub const fn cbr(bitrate: NonZeroU64) -> Self {
		Self { bitrate, qp: None }
	}
}
/// Vulkan physical-device selection.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DeviceSelect {
	/// Select the first compatible device.
	Auto,
	/// Match both Vulkan UUIDs, as importing an `OPAQUE_FD` allocation requires.
	Uuid {
		/// Device UUID.
		device_uuid: [u8; 16],
		/// Driver UUID.
		driver_uuid: [u8; 16],
	},
	/// Match a DRM render node, such as `/dev/dri/renderD128`.
	#[cfg(target_os = "linux")]
	RenderNode(std::path::PathBuf),
}
/// Encoder configuration.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Config {
	/// Codec.
	pub codec: Codec,
	/// Visible width, which must be even.
	pub width: NonZeroU32,
	/// Visible height, which must be even.
	pub height: NonZeroU32,
	/// Frame rate, for rate control and the stream's timing.
	pub framerate: FrameRate,
	/// Rate control. The stream's level covers this bitrate, so set the highest it will need.
	pub rate_control: RateControl,
	/// Pictures from one IDR picture to the next, at most [`MAX_GOP`](crate::MAX_GOP) of them.
	pub gop: NonZeroU32,
	/// Colour metadata.
	pub color: Color,
	/// Number of submitted pictures that may wait in flight for [`Encoder::receive`](crate::Encoder::receive).
	///
	/// Defaults to [`Encoder::MAX_IN_FLIGHT`](crate::Encoder::MAX_IN_FLIGHT) (2). Larger values are
	/// bounded only by the Vulkan driver's allocation limits and available device/host memory.
	pub queue_depth: NonZeroUsize,
}
impl Config {
	/// Creates a configuration with a 60 picture GOP, BT.709 colour, and a queue depth of
	/// [`Encoder::MAX_IN_FLIGHT`](crate::Encoder::MAX_IN_FLIGHT).
	///
	/// # Errors
	///
	/// [`Error::Unsupported`] if either dimension is odd, which NV12 cannot hold.
	pub fn new(
		codec: Codec,
		width: NonZeroU32,
		height: NonZeroU32,
		framerate: FrameRate,
		rate_control: RateControl,
	) -> Result<Self, Error> {
		let config = Self {
			codec,
			width,
			height,
			framerate,
			rate_control,
			gop: NonZeroU32::new(60).unwrap(),
			color: Color::default(),
			queue_depth: NonZeroUsize::new(crate::Encoder::MAX_IN_FLIGHT).unwrap(),
		};
		config.validate()?;
		Ok(config)
	}
	/// Sets colour metadata.
	#[must_use]
	pub const fn with_color(mut self, color: Color) -> Self {
		self.color = color;
		self
	}
	/// Sets the IDR interval.
	#[must_use]
	pub const fn with_gop(mut self, gop: NonZeroU32) -> Self {
		self.gop = gop;
		self
	}
	/// Sets how many submitted pictures may wait in flight at once.
	#[must_use]
	pub const fn with_queue_depth(mut self, queue_depth: NonZeroUsize) -> Self {
		self.queue_depth = queue_depth;
		self
	}
	/// The fields are public, so they are checked again when an encoder opens.
	pub(crate) fn validate(&self) -> Result<(), Error> {
		api::validate_config(self.width.get(), self.height.get(), self.gop.get()).map_err(|error| match error {
			api::ConfigError::Dimensions => unsupported("NV12 dimensions must be even"),
			api::ConfigError::Gop => {
				unsupported(format!("the IDR interval may be at most {} pictures", crate::MAX_GOP))
			}
			api::ConfigError::Qp => unsupported("QP range must be 0..=51 with min <= max"),
		})
	}
}
/// What an encoder settled on after probing its device.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Applied {
	/// Coded width, which the stream crops to the visible one.
	pub coded_width: u32,
	/// Coded height, which the stream crops to the visible one.
	pub coded_height: u32,
	/// The stream's level.
	pub level: Level,
	/// The highest bitrate [`Encoder::set_bitrate`](crate::Encoder::set_bitrate) takes, the lower
	/// of the device's and the level's.
	pub max_bitrate: u64,
	/// Quantizer bounds.
	pub qp: Qp,
}
