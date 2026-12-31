#![forbid(unsafe_code)]
use crate::Error;
use std::mem::MaybeUninit;

/// A borrowed NV12 frame with independent plane strides.
#[derive(Clone, Copy, Debug)]
pub struct Nv12Frame<'a> {
	/// Luma plane.
	pub y: &'a [u8],
	/// Luma stride.
	pub y_stride: usize,
	/// Interleaved chroma plane.
	pub uv: &'a [u8],
	/// Chroma stride.
	pub uv_stride: usize,
}
impl<'a> Nv12Frame<'a> {
	/// Borrows a tightly packed NV12 frame.
	///
	/// # Errors
	///
	/// [`Error::InvalidFrame`] if either dimension is odd or `bytes` is not exactly one frame.
	pub fn packed(bytes: &'a [u8], width: usize, height: usize) -> Result<Self, Error> {
		if !width.is_multiple_of(2) || !height.is_multiple_of(2) {
			return Err(Error::InvalidFrame("NV12 dimensions must be even".into()));
		}
		let luma = width.checked_mul(height);
		let (Some(luma), Some(total)) = (luma, luma.and_then(|luma| luma.checked_add(luma / 2))) else {
			return Err(Error::InvalidFrame("NV12 dimensions overflow".into()));
		};
		if bytes.len() != total {
			return Err(Error::InvalidFrame(
				"packed NV12 length does not match dimensions".into(),
			));
		}
		let (y, uv) = bytes.split_at(luma);
		Ok(Self {
			y,
			y_stride: width,
			uv,
			uv_stride: width,
		})
	}

	/// Whether both planes hold `width` by `height` samples.
	pub(crate) fn validate(&self, width: u32, height: u32) -> Result<(), Error> {
		let (width, height) = (width as usize, height as usize);
		let holds = |plane: &[u8], stride: usize, rows: usize| {
			let needed = rows
				.checked_sub(1)
				.and_then(|rows| rows.checked_mul(stride))
				.and_then(|bytes| bytes.checked_add(width));
			stride >= width && needed.is_some_and(|needed| plane.len() >= needed)
		};
		if !holds(self.y, self.y_stride, height) || !holds(self.uv, self.uv_stride, height / 2) {
			return Err(Error::InvalidFrame(
				"NV12 planes are shorter than their strides and dimensions".into(),
			));
		}
		Ok(())
	}

	/// Copies the visible samples into packed NV12 of the coded size, repeating the last column and
	/// row past them so the cropped edge costs few bits. It initializes every byte of `out`, which
	/// holds exactly the coded size.
	pub(crate) fn copy_padded(&self, visible: (usize, usize), coded: (usize, usize), out: &mut [MaybeUninit<u8>]) {
		debug_assert_eq!(out.len(), coded.0 * coded.1 * 3 / 2);
		let copy = |out: &mut [MaybeUninit<u8>], source: &[u8]| {
			for (out, &byte) in out.iter_mut().zip(source) {
				out.write(byte);
			}
		};
		let plane = |source: &[u8], stride: usize, rows: usize, sample: usize, out: &mut [MaybeUninit<u8>]| {
			for (y, row) in out.chunks_exact_mut(coded.0).enumerate() {
				let start = y.min(rows - 1) * stride;
				let source = &source[start..start + visible.0];
				let (inside, outside) = row.split_at_mut(visible.0);
				copy(inside, source);
				let last = &source[visible.0 - sample..];
				for pad in outside.chunks_exact_mut(sample) {
					copy(pad, last);
				}
			}
		};
		let (luma, chroma) = out.split_at_mut(coded.0 * coded.1);
		plane(self.y, self.y_stride, visible.1, 1, luma);
		plane(
			self.uv,
			self.uv_stride,
			visible.1 / 2,
			2,
			&mut chroma[..coded.0 * coded.1 / 2],
		);
	}
}
