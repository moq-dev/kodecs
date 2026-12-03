//! Pyramid vector dequantization and spreading, from libopus's celt/vq.c.
//! Copyright (c) 2007-2008 CSIRO and 2007-2009 Xiph.Org Foundation.

use super::cwrs;
use super::math;
use super::pitch::inner_prod;
use super::{MAX_FRAME, SPREAD_NONE};
use crate::safe::range;

/// Rotate pairs `stride` apart by the angle whose cosine and sine are `c` and `s`, forward
/// then back, as one spreading pass.
fn exp_rotation1(x: &mut [f32], stride: usize, c: f32, s: f32) {
	let len = x.len();
	let ms = -s;
	for i in 0..len.saturating_sub(stride) {
		let x1 = x[i];
		let x2 = x[i + stride];
		x[i + stride] = c * x2 + s * x1;
		x[i] = c * x1 + ms * x2;
	}
	if len < 2 * stride + 1 {
		return;
	}
	for i in (0..=len - 2 * stride - 1).rev() {
		let x1 = x[i];
		let x2 = x[i + stride];
		x[i + stride] = c * x2 + s * x1;
		x[i] = c * x1 + ms * x2;
	}
}

/// Spread (or with `dir` negative, unspread) the energy of `k` pulses across `x`'s `stride`
/// interleaved blocks.
pub(super) fn exp_rotation(x: &mut [f32], dir: i32, stride: usize, k: usize, spread: usize) {
	const SPREAD_FACTOR: [usize; 3] = [15, 10, 5];
	let len = x.len();
	if 2 * k >= len || spread == SPREAD_NONE {
		return;
	}
	let factor = SPREAD_FACTOR[spread - 1];
	let gain = (1.0 * len as f32) / (len + factor * k) as f32;
	let theta = 0.5 * (gain * gain);
	let c = math::cos_norm(theta);
	// sin(theta)
	let s = math::cos_norm(1.0 - theta);

	let mut stride2 = 0;
	if len >= 8 * stride {
		stride2 = 1;
		// sqrt(len/stride) with rounding: increment while (stride2+0.5)^2 < len/stride.
		while (stride2 * stride2 + stride2) * stride + (stride >> 2) < len {
			stride2 += 1;
		}
	}
	let block = len / stride;
	for x in x.chunks_exact_mut(block).take(stride) {
		if dir < 0 {
			if stride2 != 0 {
				exp_rotation1(x, stride2, s, c);
			}
			exp_rotation1(x, 1, c, s);
		} else {
			exp_rotation1(x, 1, c, -s);
			if stride2 != 0 {
				exp_rotation1(x, stride2, s, -c);
			}
		}
	}
}

/// Which of `b` interleaved blocks hold a pulse.
fn extract_collapse_mask(iy: &[i32], b: usize) -> u32 {
	if b <= 1 {
		return 1;
	}
	let n0 = iy.len() / b;
	let mut mask = 0;
	for (i, block) in iy.chunks_exact(n0).take(b).enumerate() {
		let any = block.iter().fold(0, |acc, &v| acc | v);
		mask |= u32::from(any != 0) << i;
	}
	mask
}

/// Decode `k` pulses into `x` with unit norm scaled by `gain`, returning the collapse mask of
/// its `b` blocks.
pub(super) fn alg_unquant(
	x: &mut [f32],
	k: usize,
	spread: usize,
	b: usize,
	dec: &mut range::Decoder,
	gain: f32,
) -> u32 {
	let n = x.len();
	let mut iy = [0i32; MAX_FRAME];
	let iy = &mut iy[..n];
	let ryy = cwrs::decode_pulses(iy, k, dec);
	// Normalize the integer codeword.
	let g = math::rsqrt(ryy) * gain;
	for (x, &y) in x.iter_mut().zip(iy.iter()) {
		*x = y as f32 * g;
	}
	exp_rotation(x, -1, b, k, spread);
	extract_collapse_mask(iy, b)
}

/// Scale `x` to norm `gain`.
pub(super) fn renormalise(x: &mut [f32], gain: f32) {
	let e = 1e-15 + inner_prod(x, x);
	let g = math::rsqrt(e) * gain;
	for x in x {
		*x *= g;
	}
}
