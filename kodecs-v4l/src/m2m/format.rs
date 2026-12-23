use std::{io, mem};

use crate::sys::*;
use crate::FourCC;

/// What to ask a queue for with `set_format`. The driver answers with a
/// [`Format`] that may differ in every field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request {
	/// Pixel format code
	pub fourcc: FourCC,
	/// Picture width in pixels
	pub width: u32,
	/// Picture height in pixels
	pub height: u32,
	/// Bytes to make each buffer. Leave it `None` for raw pictures, which the
	/// driver sizes itself, but set it for a compressed queue: it must hold the
	/// largest frame, which the driver can only guess.
	pub size: Option<u32>,
	/// The colours of the samples, which an encoder may write into the stream.
	/// `None` leaves the driver's own.
	pub color: Option<Color>,
}

impl Request {
	/// A request that leaves the buffer size and colours to the driver.
	pub const fn new(width: u32, height: u32, fourcc: FourCC) -> Self {
		Self {
			fourcc,
			width,
			height,
			size: None,
			color: None,
		}
	}
}

/// The format a queue uses, as its driver reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Format {
	/// Pixel format code
	pub fourcc: FourCC,
	/// Width in pixels, at least the picture's and rounded up to what the
	/// hardware codes in
	pub width: u32,
	/// Height in pixels, rounded up likewise
	pub height: u32,
	/// How each plane of a buffer is laid out, which [`Layout`](super::Layout)
	/// works out for common raw formats
	pub planes: Vec<Plane>,
}

/// One plane of a buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Plane {
	/// Bytes from the start of one row to the next, padding included, or zero in
	/// a compressed format
	pub stride: u32,
	/// Bytes the plane takes, which may be more than its rows need
	pub size: u32,
}

/// How samples map to colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
	/// The primaries and white point
	pub space: ColorSpace,
	/// The matrix from RGB to Y'CbCr
	pub encoding: Encoding,
	/// The curve from light to samples
	pub transfer: Transfer,
	/// The range samples span
	pub quantization: Quantization,
}

/// A colour space (`v4l2_colorspace`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
#[non_exhaustive]
pub enum ColorSpace {
	/// SMPTE 170M, for NTSC
	Smpte170m = v4l2_colorspace_V4L2_COLORSPACE_SMPTE170M,
	/// ITU-R BT.470 System B/G, for PAL
	Bt470bg = v4l2_colorspace_V4L2_COLORSPACE_470_SYSTEM_BG,
	/// ITU-R BT.709, for HDTV
	Bt709 = v4l2_colorspace_V4L2_COLORSPACE_REC709,
	/// ITU-R BT.2020, for UHDTV
	Bt2020 = v4l2_colorspace_V4L2_COLORSPACE_BT2020,
}

/// A Y'CbCr encoding (`v4l2_ycbcr_encoding`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
#[non_exhaustive]
pub enum Encoding {
	/// ITU-R BT.601
	Bt601 = v4l2_ycbcr_encoding_V4L2_YCBCR_ENC_601,
	/// ITU-R BT.709
	Bt709 = v4l2_ycbcr_encoding_V4L2_YCBCR_ENC_709,
	/// ITU-R BT.2020 with non-constant luminance
	Bt2020 = v4l2_ycbcr_encoding_V4L2_YCBCR_ENC_BT2020,
}

/// A transfer function (`v4l2_xfer_func`), which has none for HLG.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
#[non_exhaustive]
pub enum Transfer {
	/// ITU-R BT.709, which BT.601 and BT.2020 share
	Bt709 = v4l2_xfer_func_V4L2_XFER_FUNC_709,
	/// sRGB
	Srgb = v4l2_xfer_func_V4L2_XFER_FUNC_SRGB,
	/// SMPTE ST 2084, HDR's perceptual quantizer
	Pq = v4l2_xfer_func_V4L2_XFER_FUNC_SMPTE2084,
}

/// The range samples span (`v4l2_quantization`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
#[non_exhaustive]
pub enum Quantization {
	/// Every value
	Full = v4l2_quantization_V4L2_QUANTIZATION_FULL_RANGE,
	/// 16 to 235, or to 240 for chroma
	Limited = v4l2_quantization_V4L2_QUANTIZATION_LIM_RANGE,
}

/// Part of a picture, in pixels from its top left corner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rect {
	/// Pixels from the left edge
	pub left: u32,
	/// Rows from the top
	pub top: u32,
	/// Width in pixels
	pub width: u32,
	/// Height in pixels
	pub height: u32,
}

impl Rect {
	/// A `width` by `height` rectangle at the top left corner.
	pub const fn new(width: u32, height: u32) -> Self {
		Self {
			left: 0,
			top: 0,
			width,
			height,
		}
	}

	pub(super) fn from_raw(rect: v4l2_rect) -> io::Result<Self> {
		let origin = |at: i32| {
			u32::try_from(at)
				.map_err(|_| io::Error::new(io::ErrorKind::InvalidData, format!("the driver's rectangle is at {at}")))
		};
		Ok(Self {
			left: origin(rect.left)?,
			top: origin(rect.top)?,
			width: rect.width,
			height: rect.height,
		})
	}

	pub(super) fn to_raw(self) -> io::Result<v4l2_rect> {
		let origin = |at: u32| i32::try_from(at).map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err));
		Ok(v4l2_rect {
			left: origin(self.left)?,
			top: origin(self.top)?,
			width: self.width,
			height: self.height,
		})
	}
}

impl Request {
	/// Writes the request over `pix`, the queue's current format. What the
	/// request leaves out stays as it was: `bcm2835-codec` rejects a format built
	/// from zeros.
	pub(super) fn apply(&self, pix: &mut v4l2_pix_format_mplane) {
		pix.width = self.width;
		pix.height = self.height;
		pix.pixelformat = self.fourcc.into();
		pix.field = v4l2_field_V4L2_FIELD_NONE;
		// The driver raises this for a format whose planes are separate.
		pix.num_planes = 1;
		// Zero asks the driver to size a plane itself. The current sizes belong to
		// the format being replaced.
		// SAFETY: `v4l2_plane_pix_format` is integers, valid as zeros.
		pix.plane_fmt = unsafe { mem::zeroed() };
		pix.plane_fmt[0].sizeimage = self.size.unwrap_or(0);
		if let Some(color) = self.color {
			pix.colorspace = color.space as u32;
			// Each of these enums has fewer than 256 values.
			pix.__bindgen_anon_1.ycbcr_enc = color.encoding as u8;
			pix.xfer_func = color.transfer as u8;
			pix.quantization = color.quantization as u8;
		}
	}
}

impl Format {
	pub(super) fn from_raw(pix: &v4l2_pix_format_mplane) -> io::Result<Self> {
		// The struct is packed, so copy the array out before slicing it.
		let planes = pix.plane_fmt;
		let planes = match planes.get(..pix.num_planes.into()) {
			Some(planes) if !planes.is_empty() => planes,
			_ => {
				return Err(io::Error::new(
					io::ErrorKind::InvalidData,
					format!("the driver's format has {} planes", pix.num_planes),
				))
			}
		};
		Ok(Self {
			fourcc: FourCC::from(pix.pixelformat),
			width: pix.width,
			height: pix.height,
			planes: planes
				.iter()
				.map(|plane| Plane {
					stride: plane.bytesperline,
					size: plane.sizeimage,
				})
				.collect(),
		})
	}
}
