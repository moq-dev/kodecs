use std::{io, mem};

use crate::format::{Code, ColorSpace, Colorimetry, Encoding, Field, Quantization, Transfer};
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
	/// Colours the driver negotiated, which may differ from [`Request::color`]
	pub color: Colorimetry,
	/// Field order as reported by the driver (`v4l2_field`)
	pub field: Code<Field>,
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
			crate::rattle::rect_origin(at)
				.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, format!("the driver's rectangle is at {at}")))
		};
		Ok(Self {
			left: origin(rect.left)?,
			top: origin(rect.top)?,
			width: rect.width,
			height: rect.height,
		})
	}

	pub(super) fn to_raw(self) -> io::Result<v4l2_rect> {
		let origin = |at: u32| {
			i32::try_from(at)
				.map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "rectangle origin does not fit V4L2"))
		};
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
		let color = self.color.map(|color| {
			[
				color.space as u32,
				color.encoding as u32,
				color.transfer as u32,
				color.quantization as u32,
			]
		});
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
		if let Some([space, encoding, transfer, quantization]) = color {
			pix.colorspace = space;
			// Each of these enums has fewer than 256 values.
			pix.__bindgen_anon_1.ycbcr_enc = encoding as u8;
			pix.xfer_func = transfer as u8;
			pix.quantization = quantization as u8;
		}
	}
}

impl Format {
	pub(super) fn from_raw(pix: &v4l2_pix_format_mplane) -> io::Result<Self> {
		// The struct is packed, so copy the array out before slicing it.
		let planes = pix.plane_fmt;
		let strides = planes.map(|plane| plane.bytesperline);
		let sizes = planes.map(|plane| plane.sizeimage);
		let count = crate::rattle::plane_count(pix.num_planes.into()).ok_or_else(|| {
			io::Error::new(
				io::ErrorKind::InvalidData,
				format!("the driver's format has {} planes", pix.num_planes),
			)
		})?;
		Ok(Self {
			fourcc: FourCC::from(pix.pixelformat),
			width: pix.width,
			height: pix.height,
			color: Colorimetry::from_raw(
				pix.colorspace,
				// SAFETY: both members of the encoding union are u8.
				unsafe { pix.__bindgen_anon_1.ycbcr_enc }.into(),
				pix.xfer_func.into(),
				pix.quantization.into(),
			),
			field: Field::from_raw(pix.field),
			planes: strides[..count]
				.iter()
				.zip(&sizes[..count])
				.map(|(&stride, &size)| Plane { stride, size })
				.collect(),
		})
	}
}
