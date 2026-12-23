//! The forward DC transforms and quantization, the inverse of the decoder's scaling and transforms
//! (8.5.6 to 8.5.12) with flat scaling matrices. [`kernels`](super::kernels) has the 4x4 blocks'.

use crate::decode::tables::ZIGZAG;
use crate::decode::transform::hadamard4;

/// The quantization multipliers by `qP % 6` and coefficient class, as `NORM_CLASS` numbers
/// them: `2^15 / (LevelScale4x4 / 16)` scaled by the core transform's norms, so that a level
/// times the decoder's scale gives back the coefficient.
pub const QUANT: [[i32; 3]; 6] = [
	[13107, 5243, 8066],
	[11916, 4660, 7490],
	[10082, 4194, 6554],
	[9362, 3647, 5825],
	[8192, 3355, 5243],
	[7282, 2893, 4559],
];

/// Quantizes `value` with multiplier `quant` and `bits` of shift, rounding a third of a step
/// up, as intra blocks favour.
fn quantize(value: i32, quant: i32, bits: u32) -> i32 {
	let magnitude = ((i64::from(value.unsigned_abs()) * i64::from(quant) + (1i64 << bits) / 3) >> bits) as i32;
	if value < 0 { -magnitude } else { magnitude }
}

/// Intra 16x16's luma DC: the Hadamard transform of the 16 blocks' DC coefficients, by block in
/// raster order, halved, then quantized into `levels` in scan order, which the decoder's
/// [`luma_dc`](crate::decode::transform::luma_dc) takes back. Returns the non-zero count.
pub fn quant_luma_dc(dc: &[i32; 16], qp: i32, levels: &mut [i32; 16]) -> u8 {
	let f = hadamard4(dc);
	let bits = 16 + (qp / 6) as u32;
	let quant = QUANT[(qp % 6) as usize][0];
	let mut count = 0;
	for (i, level) in levels.iter_mut().enumerate() {
		*level = quantize(f[ZIGZAG[i] as usize] >> 1, quant, bits);
		count += u8::from(*level != 0);
	}
	count
}

/// 4:2:0 chroma DC: the 2x2 Hadamard transform of the four blocks' DC coefficients, raster
/// order, quantized at QP'C into raster order, which the decoder's
/// [`chroma_dc`](crate::decode::transform::chroma_dc) takes back. Returns the non-zero count.
pub fn quant_chroma_dc(c: &[i32; 4], qp: i32, levels: &mut [i32; 4]) -> u8 {
	let f = [
		c[0] + c[1] + c[2] + c[3],
		c[0] - c[1] + c[2] - c[3],
		c[0] + c[1] - c[2] - c[3],
		c[0] - c[1] - c[2] + c[3],
	];
	let bits = 16 + (qp / 6) as u32;
	let quant = QUANT[(qp % 6) as usize][0];
	let mut count = 0;
	for (level, f) in levels.iter_mut().zip(f) {
		*level = quantize(f, quant, bits);
		count += u8::from(*level != 0);
	}
	count
}

#[cfg(test)]
mod test;
