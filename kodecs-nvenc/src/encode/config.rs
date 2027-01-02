//! What a caller asks of an encoder, and the driver's settings for it.

use std::{
	fmt,
	num::{NonZeroU32, NonZeroUsize},
	ptr,
};

use super::Error;
use crate::{
	cuda::Size,
	sys::nvEncodeAPI::{
		GUID, NV_ENC_AV1_PROFILE_MAIN_GUID, NV_ENC_BFRAME_REF_MODE, NV_ENC_CODEC_AV1_GUID, NV_ENC_CODEC_H264_GUID,
		NV_ENC_CODEC_HEVC_GUID, NV_ENC_CONFIG, NV_ENC_CONFIG_AV1, NV_ENC_CONFIG_H264_VUI_PARAMETERS,
		NV_ENC_H264_PROFILE_BASELINE_GUID, NV_ENC_H264_PROFILE_HIGH_GUID, NV_ENC_H264_PROFILE_MAIN_GUID,
		NV_ENC_HEVC_PROFILE_MAIN_GUID, NV_ENC_LEVEL, NV_ENC_NUM_REF_FRAMES, NV_ENC_PARAMS_RC_MODE,
		NV_ENC_PRESET_P1_GUID, NV_ENC_PRESET_P2_GUID, NV_ENC_PRESET_P3_GUID, NV_ENC_PRESET_P4_GUID,
		NV_ENC_PRESET_P5_GUID, NV_ENC_PRESET_P6_GUID, NV_ENC_PRESET_P7_GUID, NV_ENC_QP, NV_ENC_RC_PARAMS,
		NV_ENC_VUI_COLOR_PRIMARIES, NV_ENC_VUI_MATRIX_COEFFS, NV_ENC_VUI_TRANSFER_CHARACTERISTIC,
		NV_ENC_VUI_VIDEO_FORMAT,
	},
};

/// The bitstream format to encode, 8-bit 4:2:0 (Annex B for H.264 and H.265, low-overhead OBUs for AV1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Codec {
	/// H.264 (AVC).
	H264(Profile),
	/// H.265 (HEVC), Main profile.
	H265,
	/// AV1, Main profile (8-bit 4:2:0). Needs an Ada or newer GPU.
	Av1,
}

impl Codec {
	pub(super) fn guid(self) -> GUID {
		match self {
			Self::H264(_) => NV_ENC_CODEC_H264_GUID,
			Self::H265 => NV_ENC_CODEC_HEVC_GUID,
			Self::Av1 => NV_ENC_CODEC_AV1_GUID,
		}
	}

	pub(super) fn profile(self) -> GUID {
		match self {
			Self::H264(Profile::Baseline) => NV_ENC_H264_PROFILE_BASELINE_GUID,
			Self::H264(Profile::Main) => NV_ENC_H264_PROFILE_MAIN_GUID,
			Self::H264(Profile::High) => NV_ENC_H264_PROFILE_HIGH_GUID,
			Self::H265 => NV_ENC_HEVC_PROFILE_MAIN_GUID,
			Self::Av1 => NV_ENC_AV1_PROFILE_MAIN_GUID,
		}
	}
}

impl fmt::Display for Codec {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(match self {
			Self::H264(_) => "H.264",
			Self::H265 => "H.265",
			Self::Av1 => "AV1",
		})
	}
}

/// The H.264 tools a decoder must have. Each profile compresses better than the one before.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Profile {
	/// Baseline, for decoders without CABAC.
	Baseline,
	/// Main, for decoders without 8x8 transforms.
	Main,
	/// High, which nearly every decoder takes.
	#[default]
	High,
}

/// NVENC's presets, from the fastest to the one with the best quality.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[expect(missing_docs, reason = "NVIDIA defines them only by their order")]
pub enum Preset {
	P1,
	P2,
	P3,
	#[default]
	P4,
	P5,
	P6,
	P7,
}

impl Preset {
	pub(super) fn guid(self) -> GUID {
		match self {
			Self::P1 => NV_ENC_PRESET_P1_GUID,
			Self::P2 => NV_ENC_PRESET_P2_GUID,
			Self::P3 => NV_ENC_PRESET_P3_GUID,
			Self::P4 => NV_ENC_PRESET_P4_GUID,
			Self::P5 => NV_ENC_PRESET_P5_GUID,
			Self::P6 => NV_ENC_PRESET_P6_GUID,
			Self::P7 => NV_ENC_PRESET_P7_GUID,
		}
	}
}

/// Pictures per second, as the fraction `numerator / denominator`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Framerate {
	/// Pictures in `denominator` seconds.
	pub numerator: NonZeroU32,
	/// Seconds in which `numerator` pictures pass.
	pub denominator: NonZeroU32,
}

impl Framerate {
	/// `numerator / denominator` pictures per second, such as 30000 / 1001.
	#[must_use]
	pub const fn new(numerator: NonZeroU32, denominator: NonZeroU32) -> Self {
		Self { numerator, denominator }
	}
}

/// A constant-quality target from 1, the finest, to 51, the coarsest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct QualityLevel(u8);

impl QualityLevel {
	/// The largest quality value NVENC accepts.
	pub const MAX: u8 = 51;

	/// Validate a constant-quality target.
	pub fn new(value: u8) -> Result<Self, Error> {
		if crate::api::quantizers(value, value) {
			Ok(Self(value))
		} else {
			Err(Error::Invalid(format!(
				"quality level {value} is not from 1 to {}",
				Self::MAX
			)))
		}
	}

	/// The numeric quality target sent to NVENC.
	#[must_use]
	pub const fn get(self) -> u8 {
		self.0
	}
}

/// A quantizer value sent to NVENC (1..=51 for H.264 and H.265; 0..=255 from [`Qp::av1`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct QpValue(u8);

impl QpValue {
	/// The largest H.264/H.265 quantizer NVENC accepts.
	pub const MAX: u8 = 51;

	/// Validate an H.264/H.265 quantizer value on the 1..=51 scale.
	pub fn new(value: u8) -> Result<Self, Error> {
		if crate::api::quantizers(value, value) {
			Ok(Self(value))
		} else {
			Err(Error::Invalid(format!(
				"QP value {value} is not from 1 to {}",
				Self::MAX
			)))
		}
	}

	/// The numeric quantizer sent to NVENC.
	#[must_use]
	pub const fn get(self) -> u8 {
		self.0
	}
}

/// How pictures spend bits. [`Encoder::set_bitrate`](super::Encoder::set_bitrate) changes the
/// bitrate later, and the buffer in proportion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Rate {
	/// Hold the stream to a bitrate, whatever the pictures need (CBR).
	Constant {
		/// Bits per second.
		bitrate: NonZeroU32,
		/// How many bits pictures may take at once, NVENC's VBV. A second of `bitrate` lets a
		/// keyframe be many times the size of other pictures.
		buffer: NonZeroU32,
	},
	/// Hold a quality, and spend no more than a peak bitrate on it (VBR with a target quality).
	Quality {
		/// The quality on the QP scale, from 1, the finest, to 51.
		level: QualityLevel,
		/// The most bits per second.
		bitrate: NonZeroU32,
		/// How many bits pictures may take at once, NVENC's VBV. NVENC drops the quality target when
		/// this holds two pictures or fewer at the peak.
		buffer: NonZeroU32,
	},
}

impl Rate {
	fn parts(&mut self) -> (&mut NonZeroU32, &mut NonZeroU32) {
		match self {
			Self::Constant { bitrate, buffer } | Self::Quality { bitrate, buffer, .. } => (bitrate, buffer),
		}
	}

	/// The same rate at another bitrate, with the buffer lasting as long.
	pub(super) fn at(mut self, new: NonZeroU32) -> Result<Self, Error> {
		let (bitrate, buffer) = self.parts();
		let scaled = crate::api::scale_buffer(buffer.get(), bitrate.get(), new.get()).map_err(|error| match error {
			crate::api::ScaleError::Overflow => {
				Error::Invalid(format!("at {new} bits per second the buffer exceeds {} bits", u32::MAX))
			}
			crate::api::ScaleError::Buffer => Error::Invalid("the scaled buffer is zero".into()),
		})?;
		*buffer = NonZeroU32::new(scaled).expect("scale_buffer proves a nonzero result");
		*bitrate = new;
		Ok(self)
	}

	pub(super) fn apply(self, rc: &mut NV_ENC_RC_PARAMS) {
		let buffer = match self {
			Self::Constant { bitrate, buffer } => {
				rc.rateControlMode = NV_ENC_PARAMS_RC_MODE::NV_ENC_PARAMS_RC_CBR;
				rc.averageBitRate = bitrate.get();
				buffer
			}
			Self::Quality { level, bitrate, buffer } => {
				rc.rateControlMode = NV_ENC_PARAMS_RC_MODE::NV_ENC_PARAMS_RC_VBR;
				// No average, so only the quality decides what a picture spends below the peak.
				rc.averageBitRate = 0;
				rc.maxBitRate = bitrate.get();
				rc.targetQuality = level.get();
				buffer
			}
		};
		rc.vbvBufferSize = buffer.get();
		rc.vbvInitialDelay = buffer.get();
	}
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
enum QpScale {
	#[default]
	Any,
	Standard,
	Av1,
}

/// Bounds on the quantizer of every picture. Without one, NVENC picks.
///
/// Use [`Qp::new`] (1..=51) for [`Codec::H264`] and [`Codec::H265`], and [`Qp::av1`] (0..=255,
/// nonzero ceiling) for [`Codec::Av1`]. Bounds are sent to NVENC unchanged without rescaling, and
/// passing bounds on the wrong scale for the configured codec is refused with [`Error::Invalid`]
/// before opening a session. Leaving [`Qp::default`] unset works for every codec.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Qp {
	min: Option<QpValue>,
	max: Option<QpValue>,
	scale: QpScale,
}

impl Qp {
	/// The coarsest H.264/H.265 quantizer.
	pub const MAX: u8 = QpValue::MAX;

	/// The coarsest AV1 quantizer index.
	pub const AV1_MAX: u8 = u8::MAX;

	/// Validate inclusive H.264/H.265 quantizer bounds on the 1..=51 scale. `None` leaves that
	/// bound to NVENC.
	pub fn new(min: Option<u8>, max: Option<u8>) -> Result<Self, Error> {
		if !crate::api::quantizers(min.unwrap_or(1), max.unwrap_or(Self::MAX)) {
			return Err(Error::Invalid(format!(
				"QP bounds {min:?} and {max:?} are not a range in 1..=51"
			)));
		}
		let scale = match (min, max) {
			(None, None) => QpScale::Any,
			_ => QpScale::Standard,
		};
		Ok(Self {
			min: min.map(QpValue),
			max: max.map(QpValue),
			scale,
		})
	}

	/// Validate inclusive AV1 quantizer index bounds on AV1's 0..=255 scale with a nonzero ceiling.
	/// `None` leaves that bound to NVENC (`min` defaults to 0, `max` to 255).
	pub fn av1(min: Option<u8>, max: Option<u8>) -> Result<Self, Error> {
		if !crate::api::av1_quantizers(min.unwrap_or(0), max.unwrap_or(Self::AV1_MAX)) {
			return Err(Error::Invalid(format!(
				"AV1 QP bounds {min:?} and {max:?} are not a range in 0..=255 with a nonzero ceiling"
			)));
		}
		let scale = match (min, max) {
			(None, None) => QpScale::Any,
			_ => QpScale::Av1,
		};
		Ok(Self {
			min: min.map(QpValue),
			max: max.map(QpValue),
			scale,
		})
	}

	/// The finest configured quantizer.
	#[must_use]
	pub const fn min(self) -> Option<QpValue> {
		self.min
	}

	/// The coarsest configured quantizer.
	#[must_use]
	pub const fn max(self) -> Option<QpValue> {
		self.max
	}

	fn apply(self, rc: &mut NV_ENC_RC_PARAMS) {
		let every = |qp: QpValue| {
			let value = u32::from(qp.get());
			NV_ENC_QP {
				qpInterP: value,
				qpInterB: value,
				qpIntra: value,
			}
		};
		if let Some(min) = self.min {
			rc.set_enableMinQP(1);
			rc.minQP = every(min);
		}
		if let Some(max) = self.max {
			rc.set_enableMaxQP(1);
			rc.maxQP = every(max);
		}
	}
}

/// The color space the stream says its samples are in. Nothing converts them to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Color {
	/// The matrix between RGB and Y'CbCr.
	pub matrix: Matrix,
	/// The chromaticities of the RGB primaries.
	pub primaries: Primaries,
	/// The curve between linear light and the RGB values.
	pub transfer: Transfer,
	/// Whether luma spans 0 to 255 rather than 16 to 235.
	pub full_range: bool,
}

/// The matrix between RGB and Y'CbCr.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Matrix {
	/// BT.601, for standard definition.
	Bt601,
	/// BT.709, for high definition.
	Bt709,
	/// BT.2020 with non-constant luminance, for ultra high definition.
	Bt2020,
}

/// The chromaticities of the RGB primaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Primaries {
	/// SMPTE 170M, the 525-line BT.601 primaries.
	Smpte170m,
	/// BT.470 System B/G, the 625-line BT.601 primaries.
	Bt470bg,
	/// BT.709, which sRGB shares.
	Bt709,
	/// BT.2020.
	Bt2020,
}

/// The curve between linear light and the RGB values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Transfer {
	/// BT.709, which BT.601 and 8-bit BT.2020 share.
	Bt709,
	/// SMPTE ST 2084, HDR10's perceptual quantizer.
	Pq,
	/// ARIB STD-B67, hybrid log-gamma.
	Hlg,
}

impl Color {
	/// 525-line BT.601 in limited range.
	pub const BT601: Self = Self {
		matrix: Matrix::Bt601,
		primaries: Primaries::Smpte170m,
		transfer: Transfer::Bt709,
		full_range: false,
	};

	/// BT.709 in limited range.
	pub const BT709: Self = Self {
		matrix: Matrix::Bt709,
		primaries: Primaries::Bt709,
		transfer: Transfer::Bt709,
		full_range: false,
	};

	/// What most players assume of an unlabelled stream: [`BT601`](Self::BT601) up to 576 rows, and
	/// [`BT709`](Self::BT709) above.
	#[must_use]
	pub const fn infer(height: u32) -> Self {
		match height <= 576 {
			true => Self::BT601,
			false => Self::BT709,
		}
	}

	fn primaries(self) -> NV_ENC_VUI_COLOR_PRIMARIES {
		type P = NV_ENC_VUI_COLOR_PRIMARIES;
		match self.primaries {
			Primaries::Smpte170m => P::NV_ENC_VUI_COLOR_PRIMARIES_SMPTE170M,
			Primaries::Bt470bg => P::NV_ENC_VUI_COLOR_PRIMARIES_BT470BG,
			Primaries::Bt709 => P::NV_ENC_VUI_COLOR_PRIMARIES_BT709,
			Primaries::Bt2020 => P::NV_ENC_VUI_COLOR_PRIMARIES_BT2020,
		}
	}

	fn transfer(self) -> NV_ENC_VUI_TRANSFER_CHARACTERISTIC {
		type T = NV_ENC_VUI_TRANSFER_CHARACTERISTIC;
		match self.transfer {
			Transfer::Bt709 => T::NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT709,
			Transfer::Pq => T::NV_ENC_VUI_TRANSFER_CHARACTERISTIC_SMPTE2084,
			Transfer::Hlg => T::NV_ENC_VUI_TRANSFER_CHARACTERISTIC_ARIB_STD_B67,
		}
	}

	fn matrix(self) -> NV_ENC_VUI_MATRIX_COEFFS {
		type M = NV_ENC_VUI_MATRIX_COEFFS;
		match self.matrix {
			Matrix::Bt601 => M::NV_ENC_VUI_MATRIX_COEFFS_SMPTE170M,
			Matrix::Bt709 => M::NV_ENC_VUI_MATRIX_COEFFS_BT709,
			Matrix::Bt2020 => M::NV_ENC_VUI_MATRIX_COEFFS_BT2020_NCL,
		}
	}

	fn apply(self, vui: &mut NV_ENC_CONFIG_H264_VUI_PARAMETERS) {
		vui.videoSignalTypePresentFlag = 1;
		vui.videoFormat = NV_ENC_VUI_VIDEO_FORMAT::NV_ENC_VUI_VIDEO_FORMAT_UNSPECIFIED;
		vui.videoFullRangeFlag = self.full_range.into();
		vui.colourDescriptionPresentFlag = 1;
		vui.colourPrimaries = self.primaries();
		vui.transferCharacteristics = self.transfer();
		vui.colourMatrix = self.matrix();
	}

	fn apply_av1(self, av1: &mut NV_ENC_CONFIG_AV1) {
		av1.colorPrimaries = self.primaries();
		av1.transferCharacteristics = self.transfer();
		av1.matrixCoefficients = self.matrix();
		av1.colorRange = u32::from(self.full_range);
		av1.chromaSamplePosition = 0;
	}
}

/// How to open an [`Encoder`](super::Encoder).
///
/// NVENC always decides which pictures are keyframes, repeats the parameter sets on each, and runs
/// with low-latency tuning, no B pictures, and no lookahead.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Config {
	/// The bitstream format.
	pub codec: Codec,
	/// The picture size, both sides even.
	pub size: Size,
	/// The pace rate control plans for.
	pub framerate: Framerate,
	/// The trade between speed and quality, [`Preset::P4`] unless set.
	pub preset: Preset,
	/// How pictures spend bits.
	pub rate: Rate,
	/// Bounds on the quantizer, none unless set.
	pub qp: Qp,
	/// Pictures from one keyframe to the next. Unless set, only the first picture and those
	/// [`Force::Idr`](super::Force::Idr) asks for are keyframes.
	pub gop: Option<NonZeroU32>,
	/// The color space to label the stream with. Nothing converts the pictures to it.
	pub color: Color,
	/// The number of pictures that may be submitted before receiving them, one unless set and at most
	/// eight.
	///
	/// With one, each picture is received before the next is submitted. More let NVENC start a picture
	/// as soon as the last is done. Submit up to this depth, then drain with blocking
	/// [`Encoder::receive`](super::Encoder::receive) calls. A GPU with several NVENC engines can still
	/// split an H.265 or AV1 picture between them.
	pub queue_depth: NonZeroUsize,
}

/// The largest supported encoder ring. Keeping this bound small makes every
/// in-flight input and bitstream slot a deliberate resource commitment.
pub const MAX_QUEUE_DEPTH: usize = 8;

impl Config {
	/// Encode `size` pictures already in `color`, with the defaults the other fields name.
	///
	/// Pass [`Color::infer`] for the height only when the color is unknown: it guesses wrong for a
	/// small picture scaled down from BT.709.
	#[must_use]
	pub fn new(codec: Codec, size: Size, framerate: Framerate, rate: Rate, color: Color) -> Self {
		Self {
			codec,
			size,
			framerate,
			preset: Preset::default(),
			rate,
			qp: Qp::default(),
			gop: None,
			color,
			queue_depth: NonZeroUsize::MIN,
		}
	}

	/// Refuse what no GPU could encode.
	pub(super) fn check(&self) -> Result<crate::api::Setup, Error> {
		let scale = match self.qp.scale {
			QpScale::Any => crate::api::QpScale::Any,
			QpScale::Standard => crate::api::QpScale::Standard,
			QpScale::Av1 => crate::api::QpScale::Av1,
		};
		crate::api::configure(
			self.size.width,
			self.size.height,
			self.queue_depth.get(),
			self.gop.map(NonZeroU32::get),
			self.codec == Codec::Av1,
			scale,
		)
		.map_err(|error| match error {
			crate::api::Invalid::Period => Error::Invalid("a zero IDR period".into()),
			crate::api::Invalid::Size => Error::Invalid(format!("{} is not an even, nonzero NV12 size", self.size)),
			crate::api::Invalid::Depth => Error::Invalid(format!(
				"queue depth {} is above the limit of {MAX_QUEUE_DEPTH}",
				self.queue_depth
			)),
			crate::api::Invalid::Scale => match self.codec {
				Codec::Av1 => {
					Error::Invalid("AV1 requires QP bounds from Qp::av1 (0..=255), not Qp::new (1..=51)".into())
				}
				Codec::H264(_) | Codec::H265 => Error::Invalid(format!(
					"{} requires QP bounds from Qp::new (1..=51), not Qp::av1 (0..=255)",
					self.codec
				)),
			},
		})
	}

	/// Set what this asks for in `config`, the driver's settings for the codec and preset.
	pub(super) fn apply(&self, config: &mut NV_ENC_CONFIG, setup: crate::api::Setup) {
		config.profileGUID = self.codec.profile();
		config.gopLength = setup.period;
		// Neither B pictures nor lookahead: the driver would hold pictures, which `encode` cannot
		// return.
		config.frameIntervalP = 1;
		config.rcParams.set_enableLookahead(0);
		config.rcParams.set_enableExtLookahead(0);
		self.rate.apply(&mut config.rcParams);
		self.qp.apply(&mut config.rcParams);
		// Every periodic keyframe is an IDR picture carrying its own parameter sets, so a decoder can
		// start at any.
		match self.codec {
			Codec::H264(_) => {
				// SAFETY: the driver filled in the preset of this codec, and any bytes are valid
				// for the integers it holds.
				let h264 = unsafe { &mut config.encodeCodecConfig.h264Config };
				h264.set_repeatSPSPPS(1);
				h264.idrPeriod = setup.period;
				self.color.apply(&mut h264.h264VUIParameters);
				// Says pictures leave in decode order. Without it a decoder sizes its reorder buffer
				// from the level, and Chrome's holds pictures for most of a GOP.
				h264.h264VUIParameters.bitstreamRestrictionFlag = 1;
			}
			Codec::H265 => {
				// SAFETY: as above.
				let hevc = unsafe { &mut config.encodeCodecConfig.hevcConfig };
				hevc.set_repeatSPSPPS(1);
				hevc.idrPeriod = setup.period;
				self.color.apply(&mut hevc.hevcVUIParameters);
			}
			Codec::Av1 => {
				// SAFETY: as above.
				let av1 = unsafe { &mut config.encodeCodecConfig.av1Config };
				av1.level = NV_ENC_LEVEL::NV_ENC_LEVEL_AV1_AUTOSELECT.0;
				av1.tier = NV_ENC_LEVEL::NV_ENC_TIER_AV1_0.0;
				av1.set_outputAnnexBFormat(0);
				av1.set_disableSeqHdr(0);
				av1.set_repeatSeqHdr(1);
				av1.set_enableIntraRefresh(0);
				av1.set_chromaFormatIDC(1);
				av1.set_inputPixelBitDepthMinus8(0);
				av1.set_pixelBitDepthMinus8(0);
				av1.set_enableCustomTileConfig(0);
				av1.set_enableFilmGrainParams(0);
				av1.idrPeriod = setup.period;
				av1.intraRefreshPeriod = 0;
				av1.intraRefreshCnt = 0;
				av1.numTileColumns = 0;
				av1.numTileRows = 0;
				av1.tileWidths = ptr::null_mut();
				av1.tileHeights = ptr::null_mut();
				av1.filmGrainParams = ptr::null_mut();
				av1.useBFramesAsRef = NV_ENC_BFRAME_REF_MODE::NV_ENC_BFRAME_REF_MODE_DISABLED;
				av1.numBwdRefs = NV_ENC_NUM_REF_FRAMES::NV_ENC_NUM_REF_FRAMES_AUTOSELECT;
				self.color.apply_av1(av1);
			}
		}
	}
}

#[cfg(test)]
mod test;
