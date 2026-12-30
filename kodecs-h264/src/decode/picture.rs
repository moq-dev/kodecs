//! Decoded pictures backed by the proven reference layout.
#![forbid(unsafe_code)]

use super::mc::Plane;
pub use crate::api::{Format, Motion};
use crate::syntax::{Error, Sps};

impl Format {
	pub fn new(sps: &Sps) -> Result<Self, Error> {
		let crop = sps.crop.map_or([0; 4], |c| [c.left, c.right, c.top, c.bottom]);
		Self::checked(
			sps.width_mbs as usize,
			sps.height_mbs as usize,
			crop.map(|x| x as usize),
		)
	}
}

impl std::fmt::Debug for Format {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Format")
			.field("coded", &self.coded(false))
			.field("visible", &(self.width(), self.height()))
			.finish()
	}
}

impl Motion {
	pub fn reset(&mut self, n: usize) {
		assert!(self.reset_motion(n), "macroblock count within MaxFS");
	}
}

/// A decoded 8-bit 4:2:0 frame. The planes retain the coded size and
/// motion-compensation padding. Its accessors apply the SPS cropping.
#[derive(Debug, Clone)]
pub struct Picture {
	pub(crate) planes: [Plane; 3],
	format: Format,
	pub(crate) tag: u64,
	pub(crate) motion: Motion,
}

/// The planes of an 8-bit 4:2:0 frame, such as a [`Picture`]'s or an
/// [`Encoder`](crate::Encoder)'s input.
#[derive(Debug, Clone, Copy)]
pub struct Yuv420<'a> {
	/// Luma.
	pub y: PlaneRef<'a>,
	/// Blue-difference chroma, half as wide and high as luma.
	pub cb: PlaneRef<'a>,
	/// Red-difference chroma, the size of `cb`.
	pub cr: PlaneRef<'a>,
}

/// One plane of a [`Yuv420`] frame.
#[derive(Debug, Clone, Copy)]
pub struct PlaneRef<'a> {
	/// The rows, `stride` bytes apart, from the first cropped sample; the last row ends after
	/// its `width` samples. The bytes between one row's last sample and the next row's first
	/// are unspecified. A plane from [`Picture::planes`] has exactly `(height - 1) * stride + width`
	/// bytes. Encoder input must contain at least that many bytes.
	pub data: &'a [u8],
	/// Bytes from one row to the next.
	pub stride: usize,
	/// Samples in each row.
	pub width: usize,
	/// Rows.
	pub height: usize,
}

impl Picture {
	pub(crate) fn new(format: &Format, tag: u64) -> Self {
		let planes = [false, true, true].map(|chroma| {
			let (width, height) = format.coded(chroma);
			Plane::new(width, height)
		});
		Self {
			planes,
			format: *format,
			tag,
			motion: Motion::new(),
		}
	}

	pub(super) fn reuse(mut self, format: &Format, tag: u64) -> Option<Self> {
		if self.format.coded(false) != format.coded(false) {
			return None;
		}
		self.format = *format;
		self.tag = tag;
		Some(self)
	}

	/// The width after cropping, in luma samples.
	pub fn width(&self) -> usize {
		self.format.width()
	}

	/// The height after cropping, in luma samples.
	pub fn height(&self) -> usize {
		self.format.height()
	}

	/// The tag [`Decoder::decode_access_unit`](super::Decoder::decode_access_unit) or
	/// [`Decoder::unit`](super::Decoder::unit) was given with the picture's first slice, or for an [`Encoder`](crate::Encoder)'s reconstruction, the
	/// frame's index from 0.
	pub fn tag(&self) -> u64 {
		self.tag
	}

	/// Its samples, cropped.
	pub fn planes(&self) -> Yuv420<'_> {
		let [y, cb, cr] = &self.planes;
		Yuv420 {
			y: self.cropped(y, false),
			cb: self.cropped(cb, true),
			cr: self.cropped(cr, true),
		}
	}

	fn cropped<'a>(&self, plane: &'a Plane, chroma: bool) -> PlaneRef<'a> {
		let (start, end, width, height) = self.format.window(chroma);
		PlaneRef {
			data: &plane.data[start..end],
			stride: plane.stride,
			width,
			height,
		}
	}

	/// Pads every plane by replicating its edges, once the picture is decoded and deblocked, so
	/// later pictures can predict from it.
	pub(crate) fn extend(&mut self) {
		for plane in &mut self.planes {
			plane.extend();
		}
	}
}
