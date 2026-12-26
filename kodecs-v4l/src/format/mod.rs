use std::{fmt, mem};

use crate::sys::*;

/// Formats a driver offers.
pub mod description;
pub use description::Description;

/// Four-character pixel format codes.
pub mod fourcc;
pub use fourcc::FourCC;

/// A code the driver reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Code<T> {
	/// Zero: the driver left it to the default (`V4L2_*_DEFAULT`, `V4L2_FIELD_ANY`).
	#[default]
	Default,
	/// A code this crate names.
	Known(T),
	/// A code this crate doesn't name. A later release may name it, so don't match on the number.
	Unknown(u32),
}

// Use the same kernel constants for the request discriminants and readback.
macro_rules! codes {
	($(#[$doc:meta])* $name:ident { $($(#[$entry_doc:meta])* $entry:ident = $raw:ident,)* }) => {
		$(#[$doc])*
		#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
		#[repr(u32)]
		#[non_exhaustive]
		pub enum $name { $($(#[$entry_doc])* $entry = $raw,)* }

		impl $name {
			pub(crate) fn from_raw(raw: u32) -> Code<Self> {
				match raw {
					0 => Code::Default,
					$(crate::sys::$raw => Code::Known(Self::$entry),)*
					_ => Code::Unknown(raw),
				}
			}
		}
	};
}

codes! {
	/// A colour space (`v4l2_colorspace`).
	ColorSpace {
		/// SMPTE 170M, for NTSC
		Smpte170m = v4l2_colorspace_V4L2_COLORSPACE_SMPTE170M,
		/// SMPTE 240M, for early HDTV
		Smpte240m = v4l2_colorspace_V4L2_COLORSPACE_SMPTE240M,
		/// ITU-R BT.709, for HDTV
		Bt709 = v4l2_colorspace_V4L2_COLORSPACE_REC709,
		/// Legacy Bt878 capture devices
		Bt878 = v4l2_colorspace_V4L2_COLORSPACE_BT878,
		/// ITU-R BT.470 System M
		Bt470m = v4l2_colorspace_V4L2_COLORSPACE_470_SYSTEM_M,
		/// ITU-R BT.470 System B/G, for PAL
		Bt470bg = v4l2_colorspace_V4L2_COLORSPACE_470_SYSTEM_BG,
		/// JPEG, with sRGB primaries and full-range BT.601 by default
		Jpeg = v4l2_colorspace_V4L2_COLORSPACE_JPEG,
		/// sRGB
		Srgb = v4l2_colorspace_V4L2_COLORSPACE_SRGB,
		/// opRGB
		Oprgb = v4l2_colorspace_V4L2_COLORSPACE_OPRGB,
		/// ITU-R BT.2020, for UHDTV
		Bt2020 = v4l2_colorspace_V4L2_COLORSPACE_BT2020,
		/// Unprocessed sensor samples
		Raw = v4l2_colorspace_V4L2_COLORSPACE_RAW,
		/// DCI-P3 digital cinema
		DciP3 = v4l2_colorspace_V4L2_COLORSPACE_DCI_P3,
	}
}

codes! {
	/// A Y'CbCr encoding (`v4l2_ycbcr_encoding`).
	Encoding {
		/// ITU-R BT.601
		Bt601 = v4l2_ycbcr_encoding_V4L2_YCBCR_ENC_601,
		/// ITU-R BT.709
		Bt709 = v4l2_ycbcr_encoding_V4L2_YCBCR_ENC_709,
		/// Extended-gamut BT.601 (xvYCC601)
		Xv601 = v4l2_ycbcr_encoding_V4L2_YCBCR_ENC_XV601,
		/// Extended-gamut BT.709 (xvYCC709)
		Xv709 = v4l2_ycbcr_encoding_V4L2_YCBCR_ENC_XV709,
		/// sYCC, equivalent to BT.601
		Sycc = v4l2_ycbcr_encoding_V4L2_YCBCR_ENC_SYCC,
		/// ITU-R BT.2020 with non-constant luminance
		Bt2020 = v4l2_ycbcr_encoding_V4L2_YCBCR_ENC_BT2020,
		/// ITU-R BT.2020 with constant luminance
		Bt2020ConstLuma = v4l2_ycbcr_encoding_V4L2_YCBCR_ENC_BT2020_CONST_LUM,
		/// SMPTE 240M
		Smpte240m = v4l2_ycbcr_encoding_V4L2_YCBCR_ENC_SMPTE240M,
	}
}

codes! {
	/// A transfer function (`v4l2_xfer_func`), which has none for HLG.
	Transfer {
		/// ITU-R BT.709, which BT.601 and BT.2020 share
		Bt709 = v4l2_xfer_func_V4L2_XFER_FUNC_709,
		/// sRGB
		Srgb = v4l2_xfer_func_V4L2_XFER_FUNC_SRGB,
		/// opRGB
		Oprgb = v4l2_xfer_func_V4L2_XFER_FUNC_OPRGB,
		/// SMPTE 240M
		Smpte240m = v4l2_xfer_func_V4L2_XFER_FUNC_SMPTE240M,
		/// Linear samples, with no transfer function applied
		None = v4l2_xfer_func_V4L2_XFER_FUNC_NONE,
		/// DCI-P3 digital cinema
		DciP3 = v4l2_xfer_func_V4L2_XFER_FUNC_DCI_P3,
		/// SMPTE ST 2084, HDR's perceptual quantizer
		Pq = v4l2_xfer_func_V4L2_XFER_FUNC_SMPTE2084,
	}
}

codes! {
	/// The range samples span (`v4l2_quantization`).
	Quantization {
		/// Every value
		Full = v4l2_quantization_V4L2_QUANTIZATION_FULL_RANGE,
		/// 16 to 235, or to 240 for chroma
		Limited = v4l2_quantization_V4L2_QUANTIZATION_LIM_RANGE,
	}
}

codes! {
	/// How a buffer stores video fields (`v4l2_field`).
	Field {
		/// Progressive frames
		None = v4l2_field_V4L2_FIELD_NONE,
		/// Top field only
		Top = v4l2_field_V4L2_FIELD_TOP,
		/// Bottom field only
		Bottom = v4l2_field_V4L2_FIELD_BOTTOM,
		/// Interleaved lines, with temporal order set by the video standard
		Interlaced = v4l2_field_V4L2_FIELD_INTERLACED,
		/// All top field lines followed by all bottom field lines
		SeqTb = v4l2_field_V4L2_FIELD_SEQ_TB,
		/// All bottom field lines followed by all top field lines
		SeqBt = v4l2_field_V4L2_FIELD_SEQ_BT,
		/// One field per buffer, alternating between top and bottom
		Alternate = v4l2_field_V4L2_FIELD_ALTERNATE,
		/// Interleaved lines, top field older
		InterlacedTb = v4l2_field_V4L2_FIELD_INTERLACED_TB,
		/// Interleaved lines, bottom field older
		InterlacedBt = v4l2_field_V4L2_FIELD_INTERLACED_BT,
	}
}

/// V4L2 colour codes as reported by the driver. Each zero means the default
/// for that component. Unknown codes are retained independently, so a driver
/// that leaves the transfer function unspecified can still signal full range.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Colorimetry {
	/// Primaries and white point (`v4l2_colorspace`)
	pub space: Code<ColorSpace>,
	/// Y'CbCr matrix (`v4l2_ycbcr_encoding`), with HSV codes retained as [`Code::Unknown`]
	pub encoding: Code<Encoding>,
	/// Transfer function (`v4l2_xfer_func`)
	pub transfer: Code<Transfer>,
	/// Sample range (`v4l2_quantization`)
	pub quantization: Code<Quantization>,
}

impl Colorimetry {
	pub(crate) fn from_raw(space: u32, encoding: u32, transfer: u32, quantization: u32) -> Self {
		Self {
			space: ColorSpace::from_raw(space),
			encoding: Encoding::from_raw(encoding),
			transfer: Transfer::from_raw(transfer),
			quantization: Quantization::from_raw(quantization),
		}
	}
}

#[derive(Debug, Copy, Clone)]
/// A single-planar image format, negotiated with
/// [`Device::set_format`](crate::Device::set_format).
#[non_exhaustive]
pub struct Format {
	/// Width in pixels
	pub width: u32,
	/// Height in pixels
	pub height: u32,
	/// Pixel format code
	pub fourcc: FourCC,
	/// Bytes per line, padding included (the luma plane's for planar YUV), or
	/// zero for a compressed format
	pub stride: u32,
	/// Bytes a buffer needs to hold one image, the most a frame can occupy
	pub size: u32,
	color: Colorimetry,
	field: Code<Field>,
}

impl Format {
	/// A capture format request; the driver fills in stride and size.
	pub const fn new(width: u32, height: u32, fourcc: FourCC) -> Self {
		Format {
			width,
			height,
			fourcc,
			stride: 0,
			size: 0,
			color: Colorimetry {
				space: Code::Default,
				encoding: Code::Default,
				transfer: Code::Default,
				quantization: Code::Default,
			},
			field: Code::Default,
		}
	}

	/// The colourimetry negotiated by the driver.
	pub const fn color(&self) -> Colorimetry {
		self.color
	}

	/// The field order negotiated by the driver.
	pub const fn field(&self) -> Code<Field> {
		self.field
	}
}

impl fmt::Display for Format {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		writeln!(f, "width          : {}", self.width)?;
		writeln!(f, "height         : {}", self.height)?;
		writeln!(f, "fourcc         : {}", self.fourcc)?;
		writeln!(f, "stride         : {}", self.stride)?;
		writeln!(f, "size           : {}", self.size)?;
		Ok(())
	}
}

impl Format {
	pub(crate) fn from_raw(fmt: v4l2_pix_format) -> Self {
		Self {
			width: fmt.width,
			height: fmt.height,
			fourcc: FourCC::from(fmt.pixelformat),
			stride: fmt.bytesperline,
			size: fmt.sizeimage,
			color: Colorimetry::from_raw(
				fmt.colorspace,
				// SAFETY: both members of the encoding union are u32.
				unsafe { fmt.__bindgen_anon_1.ycbcr_enc },
				fmt.xfer_func,
				fmt.quantization,
			),
			field: Field::from_raw(fmt.field),
		}
	}

	pub(crate) fn to_raw(self) -> v4l2_pix_format {
		v4l2_pix_format {
			width: self.width,
			height: self.height,
			pixelformat: self.fourcc.into(),
			bytesperline: self.stride,
			sizeimage: self.size,
			// SAFETY: `v4l2_pix_format` is integers, valid as zeros.
			..unsafe { mem::zeroed() }
		}
	}
}

#[cfg(test)]
mod test;
