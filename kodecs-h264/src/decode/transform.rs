//! Scaling and the inverse transforms (8.5.6, 8.5.8, 8.5.11, 8.5.12), with flat scaling
//! matrices.
//!
//! A conforming stream keeps every scaled coefficient, and every value the transforms derive
//! from them, within 16 bits (8.5.12.1, 8.5.12.2). The scaled coefficients are checked, which
//! bounds the 4x4 transform's intermediates well within `i32`; CABAC codes levels up to 2^15,
//! whose unchecked transforms would overflow.

use super::tables::{NORM_ADJUST, NORM_CLASS, ZIGZAG};
use crate::syntax::Error;

/// Refuses a value a conforming stream keeps within 16 bits.
fn bounded(value: i32) -> Result<i32, Error> {
	if (-(1 << 15)..1 << 15).contains(&value) {
		Ok(value)
	} else {
		Err(Error::Range)
	}
}

/// `LevelScale4x4(qP % 6, i, j)` with the flat weight 16 (8-315), at raster index `at`.
fn level_scale(qp: i32, at: usize) -> i32 {
	16 * NORM_ADJUST[(qp % 6) as usize][NORM_CLASS[at] as usize]
}

/// Scales a 4x4 block's coefficients, given in scan order from scan position `first`, into
/// raster order (8.5.6, 8.5.12.1); `dc` replaces coefficient 0 when the block's DC was coded
/// apart. Levels are within 2^15, so the products fit `i32` before the check.
pub fn scale(levels: &[i32; 16], first: usize, qp: i32, dc: Option<i32>, out: &mut [i32; 16]) -> Result<(), Error> {
	*out = [0; 16];
	let shift = qp / 6;
	for (i, &level) in levels[..16 - first].iter().enumerate() {
		if level == 0 {
			continue;
		}
		let at = ZIGZAG[i + first] as usize;
		let product = level * level_scale(qp, at);
		out[at] = bounded(if shift >= 4 {
			product << (shift - 4)
		} else {
			(product + (1 << (3 - shift))) >> (4 - shift)
		})?;
	}
	if let Some(dc) = dc {
		out[0] = dc;
	}
	Ok(())
}

/// The 4x4 inverse transform (8.5.12.2), adding the residual to the prediction in `dst`, `w`
/// samples of each of 4 rows `stride` apart, clipped to 8 bits.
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

/// Intra 16x16 luma DC (8.5.10): the inverse Hadamard of the 16 DC levels, in scan order, then
/// their scaling, into `dc` by block position in raster order.
pub fn luma_dc(levels: &[i32; 16], qp: i32, dc: &mut [i32; 16]) -> Result<(), Error> {
	let mut c = [0i32; 16];
	for (i, &level) in levels.iter().enumerate() {
		c[ZIGZAG[i] as usize] = level;
	}
	let f = hadamard4(&c);
	let scale = level_scale(qp, 0);
	let shift = qp / 6;
	for (out, f) in dc.iter_mut().zip(f) {
		// Within 2^19 * 400 << 2.
		*out = bounded(if qp >= 36 {
			(f * scale) << (shift - 6)
		} else {
			(f * scale + (1 << (5 - shift))) >> (6 - shift)
		})?;
	}
	Ok(())
}

/// `A c A` with the 4x4 Hadamard matrix (8-320).
fn hadamard4(c: &[i32; 16]) -> [i32; 16] {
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
pub fn chroma_dc(levels: &[i32; 4], qp: i32) -> Result<[i32; 4], Error> {
	let c = levels;
	let f = [
		c[0] + c[1] + c[2] + c[3],
		c[0] - c[1] + c[2] - c[3],
		c[0] + c[1] - c[2] - c[3],
		c[0] - c[1] - c[2] + c[3],
	];
	let scale = i64::from(level_scale(qp, 0));
	let mut dc = [0; 4];
	for (out, f) in dc.iter_mut().zip(f) {
		// Within 2^17 * 400 << 6, past `i32`.
		*out = bounded(i32::try_from(((i64::from(f) * scale) << (qp / 6)) >> 5).map_err(|_| Error::Range)?)?;
	}
	Ok(dc)
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The transform of a lone DC adds `(dc + 32) >> 6` everywhere, and of nothing changes
	/// nothing.
	#[test]
	fn dc_only() {
		let mut d = [0; 16];
		d[0] = 64 * 5;
		let mut dst = [100u8; 16];
		add4x4(&d, &mut dst, 4);
		assert_eq!(dst, [105; 16]);
		add4x4(&[0; 16], &mut dst, 4);
		assert_eq!(dst, [105; 16]);
	}

	/// Coefficients scale by `normAdjust << (qP / 6)` with flat matrices.
	#[test]
	fn flat_scaling() {
		let mut levels = [0; 16];
		levels[0] = 3;
		levels[1] = -2;
		let mut out = [0; 16];
		scale(&levels, 0, 28, None, &mut out).unwrap();
		// qP 28: qP % 6 = 4, so v = (16, 25, 20); position 0 is class 0, position 1 class 2.
		assert_eq!(out[0], (3 * 16) << 4);
		assert_eq!(out[1], (-2 * 20) << 4);
		scale(&levels, 0, 4, None, &mut out).unwrap();
		assert_eq!(out[0], 3 * 16);
	}

	/// CABAC's largest levels, past what a conforming stream scales to, are refused rather
	/// than overflowing.
	#[test]
	fn out_of_range() {
		let mut levels = [0; 16];
		levels[0] = 1 << 15;
		assert_eq!(scale(&levels, 0, 51, None, &mut [0; 16]), Err(Error::Range));
		assert_eq!(luma_dc(&levels, 51, &mut [0; 16]), Err(Error::Range));
		assert_eq!(chroma_dc(&[1 << 15; 4], 39), Err(Error::Range));
		// At qP 0, DC scales by 10: 3276 is the largest level within 16 bits.
		levels[0] = 3276;
		scale(&levels, 0, 0, None, &mut [0; 16]).unwrap();
		levels[0] = 3277;
		assert_eq!(scale(&levels, 0, 0, None, &mut [0; 16]), Err(Error::Range));
	}
}
