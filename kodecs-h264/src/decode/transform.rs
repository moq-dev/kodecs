//! Scaling and inverse transforms for 8-bit 4:2:0 (8.5.6–8.5.13), over the decoder's own in
//! `decode_residual.rt`: what the encoder reconstructs with, and the scalar twins of the inverse kernels.

use crate::syntax::Error;

/// The 4x4 scaling list when neither the SPS nor the PPS signals a matrix.
#[cfg(feature = "encode")]
pub const FLAT_4X4: [u8; 16] = [16; 16];

fn narrow<const N: usize>(values: &[i32; N]) -> Option<[i16; N]> {
	let mut narrowed = [0i16; N];
	for (out, &value) in narrowed.iter_mut().zip(values) {
		*out = i16::try_from(value).ok()?;
	}
	Some(narrowed)
}

/// Scales one 4x4 block's levels, in scan order, into raster order (8.5.6, 8.5.12.1). `first` is the
/// scan position they start from, 1 where `dc` was coded and scaled apart.
pub fn scale(
	levels: &[i32; 16],
	first: usize,
	qp: i32,
	dc: Option<i32>,
	weights: &[u8; 16],
	out: &mut [i32; 16],
) -> Result<(), Error> {
	debug_assert_eq!(first, usize::from(dc.is_some()));
	*out = crate::api::scale_block(*levels, dc, *weights, qp)?;
	Ok(())
}

/// The 4x4 inverse transform (8.5.12.2), adding the residual to the prediction in `dst`, 4
/// samples of each of 4 rows `stride` apart, clipped to 8 bits.
pub fn add4x4(d: &[i32; 16], dst: &mut [u8], stride: usize) {
	if let Some(d16) = narrow(d)
		&& crate::api::inverse4x4(dst, stride, &d16)
	{
		return;
	}
	scalar::add4x4(d, dst, stride)
}

/// Intra 16x16 luma DC (8.5.10): the inverse Hadamard of the 16 DC levels, in scan order, then
/// their scaling, into `dc` by block position in raster order.
pub fn luma_dc(levels: &[i32; 16], qp: i32, weight: u8, dc: &mut [i32; 16]) -> Result<(), Error> {
	*dc = crate::api::luma_dc(*levels, qp, weight)?;
	Ok(())
}

/// 4:2:0 chroma DC (8.5.11): the 2x2 inverse transform of the four DC levels, raster order,
/// then their scaling at `qp`, QP'C.
pub fn chroma_dc(levels: &[i32; 4], qp: i32, weight: u8) -> Result<[i32; 4], Error> {
	crate::api::chroma_dc(*levels, qp, weight)
}

/// The 8x8 inverse transform (8.5.13.2), adding the residual to the prediction in `dst`, 8
/// samples of each of 8 rows `stride` apart, clipped to 8 bits.
#[cfg(any(test, feature = "internals"))]
pub fn add8x8(d: &[i32; 64], dst: &mut [u8], stride: usize) {
	if let Some(d16) = narrow(d)
		&& crate::api::inverse8x8(dst, stride, &d16)
	{
		return;
	}
	scalar::add8x8(d, dst, stride)
}

/// The scalar transforms written from the spec's equations. The generated Rattle inverse kernels
/// are used in production when their bounded contracts accept the input.
mod scalar {
	/// [`add4x4`](super::add4x4), a row and a column at a time.
	pub fn add4x4(d: &[i32; 16], dst: &mut [u8], stride: usize) {
		let mut f = [0i32; 16];
		for i in 0..4 {
			let r = &d[4 * i..4 * i + 4];
			let e = [r[0] + r[2], r[0] - r[2], (r[1] >> 1) - r[3], r[1] + (r[3] >> 1)];
			f[4 * i] = e[0] + e[3];
			f[4 * i + 1] = e[1] + e[2];
			f[4 * i + 2] = e[1] - e[2];
			f[4 * i + 3] = e[0] - e[3];
		}
		for j in 0..4 {
			let c = [f[j], f[4 + j], f[8 + j], f[12 + j]];
			let g = [c[0] + c[2], c[0] - c[2], (c[1] >> 1) - c[3], c[1] + (c[3] >> 1)];
			let h = [g[0] + g[3], g[1] + g[2], g[1] - g[2], g[0] - g[3]];
			for (i, h) in h.into_iter().enumerate() {
				let at = i * stride + j;
				dst[at] = (i32::from(dst[at]) + ((h + 32) >> 6)).clamp(0, 255) as u8;
			}
		}
	}

	/// A row or column of the 8x8 inverse transform (8-358 to 8-381).
	#[cfg(any(test, feature = "internals"))]
	fn inverse8([d0, d1, d2, d3, d4, d5, d6, d7]: [i32; 8]) -> [i32; 8] {
		let e0 = d0 + d4;
		let e1 = -d3 + d5 - d7 - (d7 >> 1);
		let e2 = d0 - d4;
		let e3 = d1 + d7 - d3 - (d3 >> 1);
		let e4 = (d2 >> 1) - d6;
		let e5 = -d1 + d7 + d5 + (d5 >> 1);
		let e6 = d2 + (d6 >> 1);
		let e7 = d3 + d5 + d1 + (d1 >> 1);
		let f0 = e0 + e6;
		let f1 = e1 + (e7 >> 2);
		let f2 = e2 + e4;
		let f3 = e3 + (e5 >> 2);
		let f4 = e2 - e4;
		let f5 = (e3 >> 2) - e5;
		let f6 = e0 - e6;
		let f7 = e7 - (e1 >> 2);
		[f0 + f7, f2 + f5, f4 + f3, f6 + f1, f6 - f1, f4 - f3, f2 - f5, f0 - f7]
	}

	/// [`add8x8`](super::add8x8), a row and a column at a time.
	#[cfg(any(test, feature = "internals"))]
	pub fn add8x8(d: &[i32; 64], dst: &mut [u8], stride: usize) {
		let rows = d.as_chunks::<8>().0;
		let horizontal: [[i32; 8]; 8] = std::array::from_fn(|i| inverse8(rows[i]));
		for (x, _) in horizontal[0].iter().enumerate() {
			let column = std::array::from_fn(|y| horizontal[y][x]);
			for (y, sample) in inverse8(column).into_iter().enumerate() {
				let at = y * stride + x;
				dst[at] = (i32::from(dst[at]) + ((sample + 32) >> 6)).clamp(0, 255) as u8;
			}
		}
	}
}

#[cfg(test)]
mod test;
