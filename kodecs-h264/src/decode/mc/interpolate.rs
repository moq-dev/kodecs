//! Predict a block from padded samples, replicating picture edges for more distant vectors.

#[cfg(any(test, feature = "encode"))]
use super::{PAD, Plane};
#[cfg(any(test, feature = "encode"))]
pub use crate::api::Write;
#[cfg(any(test, feature = "encode"))]
use crate::api::{self, Block as Footprint};

/// The two implementations of the same sample equations in Rattle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kernels {
	/// One sample at a time, for differential tests and benchmarks.
	#[cfg(any(test, feature = "internals"))]
	Scalar,
	/// Rattle vectors, dispatched by the generated runtime.
	Simd,
}

/// A luma block of the current picture, in samples.
#[cfg(any(test, feature = "encode"))]
#[derive(Debug, Clone, Copy)]
pub struct Block {
	/// Its left edge.
	pub x: usize,
	/// Its top edge.
	pub y: usize,
	/// Its width: 4, 8, or 16.
	pub w: usize,
	/// Its height: 4, 8, or 16.
	pub h: usize,
}

/// Predicts a `w` by `h` luma block at (`x`, `y`) in the current picture, displaced by the
/// quarter-sample motion vector (`mvx`, `mvy`), into `dst` with rows `dst_stride` apart.
#[cfg(feature = "encode")]
#[expect(clippy::too_many_arguments, reason = "a block's geometry and motion")]
pub fn predict(
	kernels: &Kernels,
	dst: &mut [u8],
	dst_stride: usize,
	plane: &Plane,
	x: usize,
	y: usize,
	w: usize,
	h: usize,
	mvx: i32,
	mvy: i32,
) {
	interpolate(
		kernels,
		Write::Put,
		dst,
		dst_stride,
		plane,
		Block { x, y, w, h },
		[mvx, mvy],
	);
}

/// The luma footprint starts two samples before the integer position. An extra
/// row and column beyond the six taps cover the neighboring half sample.
#[cfg(any(test, feature = "encode"))]
#[inline]
pub fn interpolate(
	kernels: &Kernels,
	write: Write,
	dst: &mut [u8],
	dst_stride: usize,
	plane: &Plane,
	block: Block,
	mv: [i32; 2],
) -> bool {
	let Block { x, y, w, h } = block;
	let x0 = x as i64 + i64::from(mv[0] >> 2) - 2;
	let y0 = y as i64 + i64::from(mv[1] >> 2) - 2;
	let pad = PAD as i64;
	let inside = x0 >= -pad
		&& y0 >= -pad
		&& x0 + w as i64 + 6 <= plane.width as i64 + pad
		&& y0 + h as i64 + 6 <= plane.height as i64 + pad;
	let fraction = mv.map(|v| (v & 3) as u8);
	let mut region = Footprint {
		dst_stride,
		src_stride: plane.stride,
		at: 0,
		width: w,
		height: h,
	};
	if inside {
		region.at = (y0 + pad) as usize * plane.stride + (x0 + pad) as usize;
		kernels.luma(write, dst, &plane.data, region, fraction);
	} else {
		// At most 16 samples and six more for the filter footprint.
		const SIDE: usize = 16 + 6;
		let mut scratch = [0; SIDE * SIDE];
		for r in 0..h + 6 {
			let sy = (y0 + r as i64).clamp(0, plane.height as i64 - 1) as usize;
			for c in 0..w + 6 {
				let sx = (x0 + c as i64).clamp(0, plane.width as i64 - 1) as usize;
				scratch[r * SIDE + c] = plane.data[(sy + PAD) * plane.stride + sx + PAD];
			}
		}
		region.src_stride = SIDE;
		kernels.luma(write, dst, &scratch, region, fraction);
	}
	inside
}

#[cfg(any(test, feature = "encode"))]
impl Kernels {
	/// Each generated call checks the entire footprint before writing.
	#[inline(always)]
	pub(crate) fn luma(&self, write: Write, dst: &mut [u8], src: &[u8], region: Footprint, [x, y]: [u8; 2]) {
		let ok = match self {
			#[cfg(any(test, feature = "internals"))]
			Self::Scalar => api::scalar_luma(dst, src, region, x, y, write),
			Self::Simd => by_register::luma(
				region.dst_stride,
				region.src_stride,
				region.at,
				region.width,
				region.height,
				dst,
				src,
				x,
				y,
				write,
			),
		};
		assert!(ok, "invalid luma block");
	}

	/// Cb and Cr share one block geometry and displacement.
	#[cfg(feature = "internals")]
	#[expect(clippy::too_many_arguments, reason = "a block's geometry and both planes")]
	#[inline(always)]
	pub(crate) fn chroma(
		&self,
		write: Write,
		[u, v]: [&mut [u8]; 2],
		dst_stride: usize,
		[cb, cr]: [&[u8]; 2],
		at: usize,
		src_stride: usize,
		[width, height]: [usize; 2],
		[x, y]: [u8; 2],
	) {
		let region = Footprint {
			dst_stride,
			src_stride,
			at,
			width,
			height,
		};
		let ok = match self {
			#[cfg(any(test, feature = "internals"))]
			Self::Scalar => api::scalar_chroma(u, cb, region, x, y, write) && api::scalar_chroma(v, cr, region, x, y, write),
			Self::Simd => by_register::chroma_pair(
				region.dst_stride,
				region.src_stride,
				region.at,
				region.width,
				region.height,
				u,
				v,
				cb,
				cr,
				x,
				y,
				write,
			),
		};
		assert!(ok, "invalid chroma block");
	}
}

/// The generated kernels, with a block's geometry in registers. A [`Footprint`] argument goes through
/// memory, where the callee's wide loads would stall on the caller's narrower stores.
#[cfg(any(test, feature = "encode"))]
#[expect(clippy::too_many_arguments, reason = "each field in a register")]
mod by_register {
	use super::{Footprint, Write, api};

	#[inline(never)]
	pub fn luma(
		dst_stride: usize,
		src_stride: usize,
		at: usize,
		width: usize,
		height: usize,
		dst: &mut [u8],
		src: &[u8],
		x: u8,
		y: u8,
		write: Write,
	) -> bool {
		let block = Footprint {
			dst_stride,
			src_stride,
			at,
			width,
			height,
		};
		api::luma(dst, src, block, x, y, write)
	}

	#[cfg(feature = "internals")]
	#[inline(never)]
	pub fn chroma_pair(
		dst_stride: usize,
		src_stride: usize,
		at: usize,
		width: usize,
		height: usize,
		u: &mut [u8],
		v: &mut [u8],
		cb: &[u8],
		cr: &[u8],
		x: u8,
		y: u8,
		write: Write,
	) -> bool {
		let block = Footprint {
			dst_stride,
			src_stride,
			at,
			width,
			height,
		};
		api::chroma_pair(u, v, cb, cr, block, x, y, write)
	}
}
