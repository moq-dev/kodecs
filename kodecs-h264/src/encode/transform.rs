//! The forward transforms and quantization, the inverse of the decoder's scaling and transforms
//! (8.5.6 to 8.5.12) with flat scaling matrices, and SATD, the cost mode decision compares.

use crate::decode::tables::{NORM_CLASS, ZIGZAG};
use crate::decode::transform::hadamard4;

/// The 4-point Hadamard butterflies of `s`, each element a lane: the sums and differences
/// [`satd4x4`] and [`satd16x16`] take whole rows and columns at a time.
#[inline(always)]
fn hadamard<T: Copy + std::ops::Add<Output = T> + std::ops::Sub<Output = T>>(s: [T; 4]) -> [T; 4] {
	let (t0, t1, t2, t3) = (s[0] + s[1], s[0] - s[1], s[2] + s[3], s[2] - s[3]);
	[t0 + t2, t1 + t3, t0 - t2, t1 - t3]
}

/// Lanes of [`satd16x16`]: one per 4x4 block.
#[derive(Clone, Copy)]
struct Lanes([i16; 16]);

impl std::ops::Add for Lanes {
	type Output = Self;
	#[inline(always)]
	fn add(self, other: Self) -> Self {
		Self(std::array::from_fn(|i| self.0[i] + other.0[i]))
	}
}

impl std::ops::Sub for Lanes {
	type Output = Self;
	#[inline(always)]
	fn sub(self, other: Self) -> Self {
		Self(std::array::from_fn(|i| self.0[i] - other.0[i]))
	}
}

/// The quantization multipliers by `qP % 6` and coefficient class, as `NORM_CLASS` numbers
/// them: `2^15 / (LevelScale4x4 / 16)` scaled by the core transform's norms, so that a level
/// times the decoder's scale gives back the coefficient.
const QUANT: [[i32; 3]; 6] = [
	[13107, 5243, 8066],
	[11916, 4660, 7490],
	[10082, 4194, 6554],
	[9362, 3647, 5825],
	[8192, 3355, 5243],
	[7282, 2893, 4559],
];

/// The 4x4 forward core transform `Cf X Cf^T` of a residual in raster order, the inverse of
/// [`add4x4`](crate::decode::transform::add4x4) up to the scaling quantization folds in.
pub fn forward4x4(r: &[i32; 16]) -> [i32; 16] {
	let mut t = [0i32; 16];
	for i in 0..4 {
		let x = &r[4 * i..4 * i + 4];
		let (a, b, c, d) = (x[0] + x[3], x[1] + x[2], x[1] - x[2], x[0] - x[3]);
		t[4 * i] = a + b;
		t[4 * i + 1] = 2 * d + c;
		t[4 * i + 2] = a - b;
		t[4 * i + 3] = d - 2 * c;
	}
	let mut w = [0i32; 16];
	for j in 0..4 {
		let (x0, x1, x2, x3) = (t[j], t[4 + j], t[8 + j], t[12 + j]);
		let (a, b, c, d) = (x0 + x3, x1 + x2, x1 - x2, x0 - x3);
		w[j] = a + b;
		w[4 + j] = 2 * d + c;
		w[8 + j] = a - b;
		w[12 + j] = d - 2 * c;
	}
	w
}

/// Quantizes `value` with multiplier `quant` and `bits` of shift, rounding up from a third of a
/// step for intra blocks and a sixth for inter ones, whose prediction leaves noisier residuals
/// (x264's deadzones).
fn quantize(value: i32, quant: i32, bits: u32, intra: bool) -> i32 {
	let round = (1i64 << bits) / if intra { 3 } else { 6 };
	let magnitude = ((i64::from(value.unsigned_abs()) * i64::from(quant) + round) >> bits) as i32;
	if value < 0 { -magnitude } else { magnitude }
}

/// Quantizes a 4x4 block's coefficients `w` (raster order) at `qp` into `levels` in scan order
/// from scan position `first`, which the decoder's
/// [`scale`](crate::decode::transform::scale) takes back, returning the non-zero count.
pub fn quant4x4(w: &[i32; 16], qp: i32, first: usize, intra: bool, levels: &mut [i32; 16]) -> u8 {
	*levels = [0; 16];
	let bits = 15 + (qp / 6) as u32;
	let row = &QUANT[(qp % 6) as usize];
	let mut count = 0;
	for i in first..16 {
		let at = ZIGZAG[i] as usize;
		let level = quantize(w[at], row[NORM_CLASS[at] as usize], bits, intra);
		levels[i - first] = level;
		count += u8::from(level != 0);
	}
	count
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
		*level = quantize(f[ZIGZAG[i] as usize] >> 1, quant, bits, true);
		count += u8::from(*level != 0);
	}
	count
}

/// 4:2:0 chroma DC: the 2x2 Hadamard transform of the four blocks' DC coefficients, raster
/// order, quantized at QP'C into raster order, which the decoder's
/// [`chroma_dc`](crate::decode::transform::chroma_dc) takes back. Returns the non-zero count.
pub fn quant_chroma_dc(c: &[i32; 4], qp: i32, intra: bool, levels: &mut [i32; 4]) -> u8 {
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
		*level = quantize(f, quant, bits, intra);
		count += u8::from(*level != 0);
	}
	count
}

/// How much a block of quantized `levels` (scan order) is worth coding, x264's decimation score:
/// 9, past any threshold, once a level exceeds 1, and otherwise more the more its ones cluster
/// at the low frequencies. Inter coding drops blocks scoring under a threshold, whose isolated
/// ones cost more bits than the distortion they save.
pub fn decimate_score(levels: &[i32]) -> u32 {
	/// The score of a one by the zeros before it in scan order.
	const RUN: [u32; 16] = [3, 2, 2, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
	let mut score = 0;
	// The zeros since the last one, or the block's start.
	let mut run = 0;
	for &level in levels {
		match level.unsigned_abs() {
			0 => run += 1,
			1 => {
				score += RUN[run];
				run = 0;
			}
			_ => return 9,
		}
	}
	score
}

/// The sum of absolute differences of a 16x16 block, which the full-sample motion search
/// compares.
pub fn sad16x16(src: &[u8], src_stride: usize, pred: &[u8], pred_stride: usize) -> u32 {
	let mut sum = 0;
	for y in 0..16 {
		let (s, p) = (&src[y * src_stride..][..16], &pred[y * pred_stride..][..16]);
		sum += s.iter().zip(p).map(|(&a, &b)| u32::from(a.abs_diff(b))).sum::<u32>();
	}
	sum
}

/// The sum of absolute Hadamard-transformed differences of a 4x4 block, halved: a closer
/// estimate of the bits a residual costs than its plain sum of absolute differences.
pub fn satd4x4(src: &[u8], src_stride: usize, pred: &[u8], pred_stride: usize) -> u32 {
	let rows: [[i32; 4]; 4] = std::array::from_fn(|y| {
		let (s, p) = (&src[y * src_stride..][..4], &pred[y * pred_stride..][..4]);
		hadamard(std::array::from_fn(|x| i32::from(s[x]) - i32::from(p[x])))
	});
	let mut sum = 0;
	for x in 0..4 {
		for v in hadamard(rows.map(|row| row[x])) {
			sum += v.unsigned_abs();
		}
	}
	sum.div_ceil(2)
}

/// The sum of [`satd4x4`] over a 16x16 block's sixteen 4x4 blocks, the transforms run on all
/// sixteen at once, a block in each lane, so they vectorize.
pub fn satd16x16(src: &[u8], src_stride: usize, pred: &[u8], pred_stride: usize) -> u32 {
	// The differences by position in their 4x4 block, raster, then by block.
	let mut d = [Lanes([0; 16]); 16];
	for y in 0..16 {
		let (s, p) = (&src[y * src_stride..][..16], &pred[y * pred_stride..][..16]);
		for x in 0..16 {
			d[4 * (y % 4) + x % 4].0[4 * (y / 4) + x / 4] = i16::from(s[x]) - i16::from(p[x]);
		}
	}
	// At most 16 * 255 in magnitude after both passes, and 16 times that summed: within i16 and
	// u16.
	for row in d.as_chunks_mut::<4>().0 {
		*row = hadamard(*row);
	}
	let mut sums = [0u16; 16];
	for x in 0..4 {
		for v in hadamard([d[x], d[4 + x], d[8 + x], d[12 + x]]) {
			for (sum, v) in sums.iter_mut().zip(v.0) {
				*sum += v.unsigned_abs();
			}
		}
	}
	sums.iter().map(|&sum| u32::from(sum).div_ceil(2)).sum()
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::decode::transform::{FLAT_4X4, add4x4, chroma_dc, luma_dc, scale};
	use crate::encode::tests::Rng;

	/// The core transform is `Cf X Cf^T` as the spec's matrix gives it (8.5.12's inverse).
	#[test]
	fn forward_matches_the_matrix() {
		const CF: [[i32; 4]; 4] = [[1, 1, 1, 1], [2, 1, -1, -2], [1, -1, -1, 1], [1, -2, 2, -1]];
		let mut rng = Rng::new(1);
		for _ in 0..1000 {
			let r: [i32; 16] = std::array::from_fn(|_| rng.below(511) as i32 - 255);
			let mut want = [0i32; 16];
			for i in 0..4 {
				for j in 0..4 {
					want[4 * i + j] = (0..4)
						.flat_map(|k| (0..4).map(move |l| (k, l)))
						.map(|(k, l)| CF[i][k] * r[4 * k + l] * CF[j][l])
						.sum();
				}
			}
			assert_eq!(forward4x4(&r), want);
		}
	}

	/// Quantizing then reconstructing through the decoder's scaling and inverse transform comes
	/// back within the error the step size implies, and exactly at QP 0 for small residuals.
	#[test]
	fn round_trips_through_the_decoder() {
		let mut rng = Rng::new(2);
		for qp in [0, 6, 12, 20, 28, 36, 44, 51] {
			// Half a quantization step of the DC class, in samples.
			let step = 0.625 * 2f64.powf(f64::from(qp) / 6.0);
			for _ in 0..200 {
				let pred = rng.below(256) as u8;
				let r: [i32; 16] =
					std::array::from_fn(|_| (rng.below(64) as i32 - 32).clamp(-i32::from(pred), 255 - i32::from(pred)));
				let mut levels = [0; 16];
				quant4x4(&forward4x4(&r), qp, 0, qp % 2 == 0, &mut levels);
				let mut d = [0; 16];
				scale(&levels, 0, qp, None, &FLAT_4X4, &mut d).unwrap();
				let mut out = [pred; 16];
				add4x4(&d, &mut out, 4);
				for (o, r) in out.iter().zip(r) {
					let err = (i32::from(*o) - i32::from(pred) - r).abs();
					assert!(
						f64::from(err) <= 2.0 * step + 1.0,
						"qp {qp}: error {err} over step {step}"
					);
				}
			}
		}
	}

	/// The DC transforms quantize what the decoder's DC scaling takes back to the coefficients'
	/// scale.
	#[test]
	fn dc_round_trips() {
		let mut rng = Rng::new(3);
		for qp in [10, 26, 40] {
			for _ in 0..100 {
				let flat = rng.below(200) as i32 - 100;
				// A flat residual's 4x4 transform puts 16 times it in DC, which luma_dc and
				// scale return as 64 times it for the inverse transform's final shift.
				let dc = [16 * flat; 16];
				let mut levels = [0; 16];
				quant_luma_dc(&dc, qp, &mut levels);
				let mut back = [0; 16];
				luma_dc(&levels, qp, FLAT_4X4[0], &mut back).unwrap();
				let tolerance = 64 * (2.0 * 0.625 * 2f64.powf(f64::from(qp) / 6.0)) as i32 + 64;
				for b in back {
					assert!((b - 64 * flat).abs() <= tolerance, "qp {qp}: {b} for {flat}");
				}
				let mut levels = [0; 4];
				quant_chroma_dc(&[16 * flat; 4], qp, true, &mut levels);
				for b in chroma_dc(&levels, qp, FLAT_4X4[0]).unwrap() {
					assert!((b - 64 * flat).abs() <= tolerance, "qp {qp}: {b} for {flat}");
				}
			}
		}
	}

	/// x264's worked cases: a level past 1 scores 9, and ones score by the zeros before them.
	#[test]
	fn decimation_scores() {
		let mut levels = [0i32; 16];
		assert_eq!(decimate_score(&levels), 0);
		levels[0] = 1;
		assert_eq!(decimate_score(&levels), 3);
		levels[2] = -1;
		// The one at 2 follows a zero (2), the one at 0 none (3).
		assert_eq!(decimate_score(&levels), 5);
		levels[15] = 1;
		// Twelve zeros before the last one score nothing.
		assert_eq!(decimate_score(&levels), 5);
		levels[5] = 2;
		assert_eq!(decimate_score(&levels), 9);
	}

	#[test]
	fn sad_counts_differences() {
		let a = [10u8; 256];
		let mut b = a;
		b[17] = 13;
		b[255] = 4;
		assert_eq!(sad16x16(&a, 16, &b, 16), 9);
	}

	/// Both SATDs sum the absolute values of the spec's Hadamard transform, the 16x16 one block
	/// by block, including at the extremes.
	#[test]
	fn satd_matches_the_transform() {
		let mut rng = Rng::new(6);
		for n in 0..500 {
			let src: Vec<u8> = (0..256).map(|_| rng.below(256) as u8).collect();
			let pred: Vec<u8> = match n % 3 {
				0 => (0..256).map(|_| rng.below(256) as u8).collect(),
				1 => src.iter().map(|&s| if s < 128 { 255 } else { 0 }).collect(),
				_ => src.iter().map(|&s| s.saturating_add(rng.below(8) as u8)).collect(),
			};
			let mut total = 0;
			for b in 0..16 {
				let at = 64 * (b / 4) + 4 * (b % 4);
				let d: [i32; 16] = std::array::from_fn(|i| {
					let k = at + 16 * (i / 4) + i % 4;
					i32::from(src[k]) - i32::from(pred[k])
				});
				let want = hadamard4(&d).iter().map(|v| v.unsigned_abs()).sum::<u32>().div_ceil(2);
				assert_eq!(satd4x4(&src[at..], 16, &pred[at..], 16), want);
				total += want;
			}
			assert_eq!(satd16x16(&src, 16, &pred, 16), total);
		}
	}

	#[test]
	fn satd_of_equal_blocks_is_zero() {
		let a = [7u8; 16];
		assert_eq!(satd4x4(&a, 4, &a, 4), 0);
		let mut b = a;
		b[5] = 9;
		assert_eq!(satd4x4(&a, 4, &b, 4), 16);
	}
}
