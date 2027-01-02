#![forbid(unsafe_code)]
use crate::{Error, api};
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
		let luma = api::packed_nv12(bytes.len(), width, height).map_err(|error| match error {
			api::InputError::OddDimensions => Error::InvalidFrame("NV12 dimensions must be even".into()),
			api::InputError::Overflow => Error::InvalidFrame("NV12 dimensions overflow".into()),
			api::InputError::LengthMismatch => {
				Error::InvalidFrame("packed NV12 length does not match dimensions".into())
			}
			api::InputError::PlaneTooShort => {
				Error::InvalidFrame("NV12 planes are shorter than their strides and dimensions".into())
			}
		})?;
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
		api::validate_nv12(
			width,
			height,
			self.y.len(),
			self.y_stride,
			self.uv.len(),
			self.uv_stride,
		)
		.map_err(|_| Error::InvalidFrame("NV12 planes are shorter than their strides and dimensions".into()))
	}

	/// Copies the visible samples into packed NV12 of the coded size, repeating the last column and
	/// row past them so the cropped edge costs few bits. It initializes every byte of `out`, which
	/// holds exactly the coded size.
	pub(crate) fn copy_padded(&self, visible: (usize, usize), coded: (usize, usize), out: &mut [MaybeUninit<u8>]) {
		let plan = api::copy_padded_plan(
			visible.0,
			visible.1,
			coded.0,
			coded.1,
			self.y.len(),
			self.y_stride,
			self.uv.len(),
			self.uv_stride,
			out.len(),
		)
		.expect("validated NV12 planes and coded staging buffer");
		let copy = |out: &mut [MaybeUninit<u8>], source: &[u8]| {
			for (out, &byte) in out.iter_mut().zip(source) {
				out.write(byte);
			}
		};
		let plane = |source: &[u8], layout: api::PlanePlan, out: &mut [MaybeUninit<u8>]| {
			let (rows, last) = source.split_at(layout.last_start);
			let sources = rows.chunks(layout.stride).chain(std::iter::repeat(last));
			for (row, source) in out.chunks_exact_mut(layout.coded_width).zip(sources) {
				let (inside, outside) = row.split_at_mut(layout.width);
				let source = &source[..layout.width];
				copy(inside, source);
				let edge = &source[layout.edge..];
				for pad in outside.chunks_exact_mut(edge.len()) {
					copy(pad, edge);
				}
			}
		};
		let (luma, chroma) = out.split_at_mut(plan.luma_bytes);
		plane(self.y, plan.y, luma);
		plane(self.uv, plan.uv, chroma);
	}
}
