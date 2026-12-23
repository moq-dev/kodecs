//! Scaling and inverse transforms for 8-bit 4:2:0 (8.5.6–8.5.13).

use super::tables::{NORM_ADJUST, NORM_CLASS, ZIGZAG};
use crate::syntax::{Error, Matrix};

/// The 4x4 scaling list when neither the SPS nor the PPS signals a matrix.
pub const FLAT_4X4: [u8; 16] = [16; 16];

/// Scaling lists selected for a slice (7.4.2.2), in scan order.
pub struct Scaling<'a>(pub Option<&'a Matrix>);

impl Scaling<'_> {
	/// A 4x4 list of Y, Cb, or Cr, by macroblock prediction kind (8.5.9).
	pub fn list4(&self, intra: bool, plane: usize) -> &[u8; 16] {
		self.0.map_or(&FLAT_4X4, |m| {
			&m.lists_4x4.as_chunks::<16>().0[3 * usize::from(!intra) + plane]
		})
	}

	/// The luma 8x8 list, by macroblock prediction kind (8.5.9).
	pub fn list8(&self, intra: bool) -> &[u8; 64] {
		self.0
			.map_or(&[16; 64], |m| &m.lists_8x8.as_chunks::<64>().0[usize::from(!intra)])
	}
}

/// Refuses a scaled coefficient outside the 16-bit range. This also keeps both inverse
/// transform passes within `i32`, including when decoding damaged input.
fn bounded(value: i64) -> Result<i32, Error> {
	i16::try_from(value).map(i32::from).map_err(|_| Error::Range)
}

/// Power-of-two scaling with rounding for a right shift.
fn scaled(product: i64, shift: i32) -> Result<i32, Error> {
	bounded(if shift >= 0 {
		product << shift
	} else {
		(product + (1 << (-shift - 1))) >> -shift
	})
}

/// Scales a 4x4 block's coefficients, given in scan order from scan position `first`, into
/// raster order (8.5.6, 8.5.12.1). `dc` replaces coefficient 0 when coded apart.
pub fn scale(
	levels: &[i32; 16],
	first: usize,
	qp: i32,
	dc: Option<i32>,
	weights: &[u8; 16],
	out: &mut [i32; 16],
) -> Result<(), Error> {
	*out = [0; 16];
	let norm = &NORM_ADJUST[(qp % 6) as usize];
	for (i, &level) in levels[..16 - first].iter().enumerate() {
		if level == 0 {
			continue;
		}
		let scan = i + first;
		let at = ZIGZAG[scan] as usize;
		let factor = i32::from(weights[scan]) * norm[NORM_CLASS[at] as usize];
		out[at] = scaled(i64::from(level) * i64::from(factor), qp / 6 - 4)?;
	}
	if let Some(dc) = dc {
		out[0] = dc;
	}
	Ok(())
}

/// The 4x4 inverse transform (8.5.12.2), adding the residual to the prediction in `dst`, 4
/// samples of each of 4 rows `stride` apart, clipped to 8 bits.
pub fn add4x4(d: &[i32; 16], dst: &mut [u8], stride: usize) {
	#[cfg(any(
		all(target_arch = "aarch64", target_feature = "neon"),
		all(target_arch = "x86_64", target_feature = "sse2")
	))]
	// SAFETY: the target has the feature, by the `cfg`.
	unsafe {
		simd::add4x4(d, dst, stride)
	}
	#[cfg(not(any(
		all(target_arch = "aarch64", target_feature = "neon"),
		all(target_arch = "x86_64", target_feature = "sse2")
	)))]
	scalar::add4x4(d, dst, stride)
}

/// Intra 16x16 luma DC (8.5.10): the inverse Hadamard of the 16 DC levels, in scan order, then
/// their scaling, into `dc` by block position in raster order.
pub fn luma_dc(levels: &[i32; 16], qp: i32, weight: u8, dc: &mut [i32; 16]) -> Result<(), Error> {
	let mut c = [0i32; 16];
	for (i, &level) in levels.iter().enumerate() {
		c[ZIGZAG[i] as usize] = level;
	}
	let f = hadamard4(&c);
	let factor = i64::from(weight) * i64::from(NORM_ADJUST[(qp % 6) as usize][0]);
	for (out, f) in dc.iter_mut().zip(f) {
		*out = scaled(i64::from(f) * factor, qp / 6 - 6)?;
	}
	Ok(())
}

/// `A c A` with the 4x4 Hadamard matrix (8-320).
pub fn hadamard4(c: &[i32; 16]) -> [i32; 16] {
	let mut t = [0i32; 16];
	for i in 0..4 {
		let r = &c[4 * i..4 * i + 4];
		t[4 * i] = r[0] + r[1] + r[2] + r[3];
		t[4 * i + 1] = r[0] + r[1] - r[2] - r[3];
		t[4 * i + 2] = r[0] - r[1] - r[2] + r[3];
		t[4 * i + 3] = r[0] - r[1] + r[2] - r[3];
	}
	let mut f = [0i32; 16];
	for j in 0..4 {
		let c = [t[j], t[4 + j], t[8 + j], t[12 + j]];
		f[j] = c[0] + c[1] + c[2] + c[3];
		f[4 + j] = c[0] + c[1] - c[2] - c[3];
		f[8 + j] = c[0] - c[1] - c[2] + c[3];
		f[12 + j] = c[0] - c[1] + c[2] - c[3];
	}
	f
}

/// 4:2:0 chroma DC (8.5.11): the 2x2 inverse transform of the four DC levels, raster order,
/// then their scaling at `qp`, QP'C.
pub fn chroma_dc(levels: &[i32; 4], qp: i32, weight: u8) -> Result<[i32; 4], Error> {
	let c = levels;
	let f = [
		c[0] + c[1] + c[2] + c[3],
		c[0] - c[1] + c[2] - c[3],
		c[0] + c[1] - c[2] - c[3],
		c[0] - c[1] - c[2] + c[3],
	];
	let factor = i64::from(weight) * i64::from(NORM_ADJUST[(qp % 6) as usize][0]);
	let mut dc = [0; 4];
	for (out, f) in dc.iter_mut().zip(f) {
		*out = bounded(((i64::from(f) * factor) << (qp / 6)) >> 5)?;
	}
	Ok(dc)
}

/// Raster positions of 8x8 coefficients and weights in frame scan order (Figure 8-9).
const ZIGZAG_8X8: [usize; 64] = [
	0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21,
	28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54,
	47, 55, 62, 63,
];

/// The normalization factor by QP remainder and position (8-317, 8-318). The classes repeat
/// every four rows and columns.
const NORM_ADJUST_8X8: [[i32; 6]; 6] = [
	[20, 18, 32, 19, 25, 24],
	[22, 19, 35, 21, 28, 26],
	[26, 23, 42, 24, 33, 31],
	[28, 25, 45, 26, 35, 33],
	[32, 28, 51, 30, 40, 38],
	[36, 32, 58, 34, 46, 43],
];
const NORM_CLASS_8X8: [[usize; 4]; 4] = [[0, 3, 4, 3], [3, 1, 5, 1], [4, 5, 2, 5], [3, 1, 5, 1]];

/// Scales the four interleaved coefficient lists for an 8x8 transform (8.5.7, 8.5.13.1).
pub fn scale8x8(levels: &[[i32; 16]; 4], qp: i32, weights: &[u8; 64]) -> Result<[i32; 64], Error> {
	let mut out = [0; 64];
	let norm = &NORM_ADJUST_8X8[(qp % 6) as usize];
	for (i, at) in ZIGZAG_8X8.into_iter().enumerate() {
		let level = levels[i % 4][i / 4];
		if level != 0 {
			let class = NORM_CLASS_8X8[at / 8 % 4][at % 4];
			let factor = i32::from(weights[i]) * norm[class];
			out[at] = scaled(i64::from(level) * i64::from(factor), qp / 6 - 6)?;
		}
	}
	Ok(out)
}

/// The 8x8 inverse transform (8.5.13.2), adding the residual to the prediction in `dst`, 8
/// samples of each of 8 rows `stride` apart, clipped to 8 bits.
pub fn add8x8(d: &[i32; 64], dst: &mut [u8], stride: usize) {
	#[cfg(any(
		all(target_arch = "aarch64", target_feature = "neon"),
		all(target_arch = "x86_64", target_feature = "sse2")
	))]
	// SAFETY: the target has the feature, by the `cfg`.
	unsafe {
		simd::add8x8(d, dst, stride)
	}
	#[cfg(not(any(
		all(target_arch = "aarch64", target_feature = "neon"),
		all(target_arch = "x86_64", target_feature = "sse2")
	)))]
	scalar::add8x8(d, dst, stride)
}

/// The transforms written from the spec's equations: the twins the tests hold [`simd`] to, and what
/// a target without vectors runs.
#[cfg(any(
	test,
	not(any(
		all(target_arch = "aarch64", target_feature = "neon"),
		all(target_arch = "x86_64", target_feature = "sse2")
	))
))]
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

#[cfg(any(
	all(target_arch = "aarch64", target_feature = "neon"),
	all(target_arch = "x86_64", target_feature = "sse2")
))]
mod simd;

#[cfg(test)]
mod test;
