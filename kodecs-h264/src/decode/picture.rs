//! Decoded pictures: padded planes the decoder reconstructs into and predicts from.

use super::mc::{PAD, Plane};

/// A decoded 8-bit 4:2:0 frame.
///
/// Its planes keep the coded size and the padding motion compensation reads; the accessors
/// apply the SPS's cropping.
#[derive(Debug, Clone)]
pub struct Picture {
	/// Y, Cb, and Cr, padded.
	pub(super) planes: [Plane; 3],
	/// Luma samples cropped from the left, right, top, and bottom.
	pub(super) crop: [usize; 4],
	/// The tag of the first NAL unit of its access unit.
	pub(super) tag: u64,
}

/// One plane of a [`Picture`], cropped.
#[derive(Debug, Clone, Copy)]
pub struct PlaneRef<'a> {
	/// The rows, `stride` bytes apart, from the first cropped sample; the last row ends after
	/// its `width` samples.
	pub data: &'a [u8],
	/// Bytes from one row to the next.
	pub stride: usize,
	/// Samples in each row.
	pub width: usize,
	/// Rows.
	pub height: usize,
}

impl Picture {
	/// A picture of `width_mbs` by `height_mbs` macroblocks.
	pub(super) fn new(width_mbs: usize, height_mbs: usize, crop: [usize; 4]) -> Self {
		let (width, height) = (16 * width_mbs, 16 * height_mbs);
		Self {
			planes: [
				Plane::new(width, height),
				Plane::new(width / 2, height / 2),
				Plane::new(width / 2, height / 2),
			],
			crop,
			tag: 0,
		}
	}

	/// Whether the picture holds `width_mbs` by `height_mbs` macroblocks.
	pub(super) fn fits(&self, width_mbs: usize, height_mbs: usize) -> bool {
		self.planes[0].width == 16 * width_mbs && self.planes[0].height == 16 * height_mbs
	}

	/// The width after cropping, in luma samples.
	pub fn width(&self) -> usize {
		self.planes[0].width - self.crop[0] - self.crop[1]
	}

	/// The height after cropping, in luma samples.
	pub fn height(&self) -> usize {
		self.planes[0].height - self.crop[2] - self.crop[3]
	}

	/// The tag [`Decoder::decode`](super::Decoder::decode) was given with the first NAL unit of
	/// the picture's access unit.
	pub fn tag(&self) -> u64 {
		self.tag
	}

	/// Plane `index`: 0 for Y, 1 for Cb, 2 for Cr.
	///
	/// # Panics
	///
	/// When `index` is over 2.
	pub fn plane(&self, index: usize) -> PlaneRef<'_> {
		let plane = &self.planes[index];
		let shift = usize::from(index > 0);
		let (left, top) = (self.crop[0] >> shift, self.crop[2] >> shift);
		let width = self.width() >> shift;
		let height = self.height() >> shift;
		let start = (top + PAD) * plane.stride + left + PAD;
		let end = start + (height - 1) * plane.stride + width;
		PlaneRef {
			data: &plane.data[start..end],
			stride: plane.stride,
			width,
			height,
		}
	}

	/// Pads every plane by replicating its edges, once the picture is decoded and deblocked, so
	/// later pictures can predict from it.
	pub(super) fn extend(&mut self) {
		for plane in &mut self.planes {
			plane.extend();
		}
	}
}
