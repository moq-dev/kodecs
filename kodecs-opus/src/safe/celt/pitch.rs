//! Pitch search for packet loss concealment, and the correlation kernels it shares with
//! linear prediction, from libopus's celt/pitch.c and celt/pitch.h.
//! Copyright (c) 2007-2008 CSIRO and 2007-2009 Xiph.Org Foundation.

use super::lpc;
use super::math;

/// Accumulate four correlations of `x[..len]` against `y` at lags 0 to 3, in libopus's
/// unrolled order.
pub(super) fn xcorr_kernel(x: &[f32], y: &[f32], sum: &mut [f32; 4], len: usize) {
	let mut xi = 0;
	let mut yi = 0;
	let next = |pos: &mut usize, data: &[f32]| {
		let value = data[*pos];
		*pos += 1;
		value
	};
	let mut y0 = next(&mut yi, y);
	let mut y1 = next(&mut yi, y);
	let mut y2 = next(&mut yi, y);
	let mut y3 = 0.0;
	let mut j = 0;
	while j + 3 < len {
		let tmp = next(&mut xi, x);
		y3 = next(&mut yi, y);
		sum[0] += tmp * y0;
		sum[1] += tmp * y1;
		sum[2] += tmp * y2;
		sum[3] += tmp * y3;
		let tmp = next(&mut xi, x);
		y0 = next(&mut yi, y);
		sum[0] += tmp * y1;
		sum[1] += tmp * y2;
		sum[2] += tmp * y3;
		sum[3] += tmp * y0;
		let tmp = next(&mut xi, x);
		y1 = next(&mut yi, y);
		sum[0] += tmp * y2;
		sum[1] += tmp * y3;
		sum[2] += tmp * y0;
		sum[3] += tmp * y1;
		let tmp = next(&mut xi, x);
		y2 = next(&mut yi, y);
		sum[0] += tmp * y3;
		sum[1] += tmp * y0;
		sum[2] += tmp * y1;
		sum[3] += tmp * y2;
		j += 4;
	}
	if j < len {
		let tmp = next(&mut xi, x);
		y3 = next(&mut yi, y);
		sum[0] += tmp * y0;
		sum[1] += tmp * y1;
		sum[2] += tmp * y2;
		sum[3] += tmp * y3;
	}
	if j + 1 < len {
		let tmp = next(&mut xi, x);
		y0 = next(&mut yi, y);
		sum[0] += tmp * y1;
		sum[1] += tmp * y2;
		sum[2] += tmp * y3;
		sum[3] += tmp * y0;
	}
	if j + 2 < len {
		let tmp = next(&mut xi, x);
		y1 = next(&mut yi, y);
		sum[0] += tmp * y2;
		sum[1] += tmp * y3;
		sum[2] += tmp * y0;
		sum[3] += tmp * y1;
	}
}

/// The inner product of `x` and the start of `y`.
pub(super) fn inner_prod(x: &[f32], y: &[f32]) -> f32 {
	let mut xy = 0.0f32;
	for (&a, &b) in x.iter().zip(y) {
		xy += a * b;
	}
	xy
}

/// Correlate `x` against `y` at lags `0..xcorr.len()`.
pub(in crate::safe) fn pitch_xcorr(x: &[f32], y: &[f32], xcorr: &mut [f32]) {
	let len = x.len();
	let max_pitch = xcorr.len();
	let mut i = 0;
	while i + 3 < max_pitch {
		let mut sum = [0.0; 4];
		xcorr_kernel(x, &y[i..], &mut sum, len);
		xcorr[i..i + 4].copy_from_slice(&sum);
		i += 4;
	}
	while i < max_pitch {
		xcorr[i] = inner_prod(x, &y[i..i + len]);
		i += 1;
	}
}

/// The two lags with the best normalized correlation, best first.
fn find_best_pitch(xcorr: &[f32], y: &[f32], len: usize) -> [usize; 2] {
	let mut syy = 1.0f32;
	let mut best_num = [-1.0f32; 2];
	let mut best_den = [0.0f32; 2];
	let mut best_pitch = [0, 1];
	for &v in &y[..len] {
		syy += v * v;
	}
	for (i, &corr) in xcorr.iter().enumerate() {
		if corr > 0.0 {
			// Scaled so squaring neither underflows nor overflows.
			let xcorr16 = corr * 1e-12;
			let num = xcorr16 * xcorr16;
			if num * best_den[1] > best_num[1] * syy {
				if num * best_den[0] > best_num[0] * syy {
					best_num[1] = best_num[0];
					best_den[1] = best_den[0];
					best_pitch[1] = best_pitch[0];
					best_num[0] = num;
					best_den[0] = syy;
					best_pitch[0] = i;
				} else {
					best_num[1] = num;
					best_den[1] = syy;
					best_pitch[1] = i;
				}
			}
		}
		syy += y[i + len] * y[i + len] - y[i] * y[i];
		syy = math::max(1.0, syy);
	}
	best_pitch
}

/// Five-tap FIR filter in place.
fn fir5(x: &mut [f32], num: &[f32; 5]) {
	let mut mem = [0.0f32; 5];
	for x in x {
		let mut sum = *x;
		for (&n, &m) in num.iter().zip(&mem) {
			sum += n * m;
		}
		mem.copy_within(..4, 1);
		mem[0] = *x;
		*x = sum;
	}
}

/// Downsample the channels of `x` by two into `x_lp`, mixed and whitened by a fourth order
/// predictor with an added zero.
pub(super) fn pitch_downsample(x: &[&[f32]], x_lp: &mut [f32]) {
	const FACTOR: usize = 2;
	const OFFSET: usize = FACTOR / 2;
	let len = x_lp.len();
	for i in 1..len {
		x_lp[i] = 0.25 * x[0][FACTOR * i - OFFSET] + 0.25 * x[0][FACTOR * i + OFFSET] + 0.5 * x[0][FACTOR * i];
	}
	x_lp[0] = 0.25 * x[0][OFFSET] + 0.5 * x[0][0];
	if let Some(x1) = x.get(1) {
		for i in 1..len {
			x_lp[i] += 0.25 * x1[FACTOR * i - OFFSET] + 0.25 * x1[FACTOR * i + OFFSET] + 0.5 * x1[FACTOR * i];
		}
		x_lp[0] += 0.25 * x1[OFFSET] + 0.5 * x1[0];
	}
	let mut ac = [0.0f32; 5];
	lpc::autocorr(x_lp, &mut ac, None);
	// A noise floor of -40 dB.
	ac[0] *= 1.0001;
	// Lag windowing.
	for (i, ac) in ac.iter_mut().enumerate().skip(1) {
		*ac -= *ac * (0.008 * i as f32) * (0.008 * i as f32);
	}
	let mut lpc = [0.0f32; 4];
	lpc::lpc(&mut lpc, &ac);
	let mut tmp = 1.0f32;
	for lpc in &mut lpc {
		tmp *= 0.9;
		*lpc *= tmp;
	}
	// Add a zero.
	let c1 = 0.8f32;
	let lpc2 = [
		lpc[0] + 0.8,
		lpc[1] + c1 * lpc[0],
		lpc[2] + c1 * lpc[1],
		lpc[3] + c1 * lpc[2],
		c1 * lpc[3],
	];
	fir5(x_lp, &lpc2);
}

/// The pitch period, in samples of `x_lp`'s rate times two, at which `y` best matches `x_lp`,
/// searched up to `max_pitch`.
pub(super) fn pitch_search(x_lp: &[f32], y: &[f32], len: usize, max_pitch: usize) -> usize {
	const MAX_LEN: usize = super::DECODE_BUFFER_SIZE;
	let lag = len + max_pitch;
	let mut x_lp4 = [0.0f32; MAX_LEN >> 2];
	let mut y_lp4 = [0.0f32; MAX_LEN >> 2];
	let mut xcorr = [0.0f32; super::MAX_PERIOD >> 1];
	let x_lp4 = &mut x_lp4[..len >> 2];
	let y_lp4 = &mut y_lp4[..lag >> 2];
	let xcorr = &mut xcorr[..max_pitch >> 1];
	// Downsample by 2 again.
	for (j, v) in x_lp4.iter_mut().enumerate() {
		*v = x_lp[2 * j];
	}
	for (j, v) in y_lp4.iter_mut().enumerate() {
		*v = y[2 * j];
	}

	// Coarse search with 4x decimation.
	pitch_xcorr(x_lp4, y_lp4, &mut xcorr[..max_pitch >> 2]);
	let best_pitch = find_best_pitch(&xcorr[..max_pitch >> 2], y_lp4, len >> 2);

	// Finer search with 2x decimation.
	for (i, corr) in xcorr.iter_mut().enumerate() {
		*corr = 0.0;
		if i.abs_diff(2 * best_pitch[0]) > 2 && i.abs_diff(2 * best_pitch[1]) > 2 {
			continue;
		}
		let sum = inner_prod(&x_lp[..len >> 1], &y[i..]);
		*corr = math::max(-1.0, sum);
	}
	let best_pitch = find_best_pitch(xcorr, y, len >> 1);

	// Refine by pseudo-interpolation.
	let offset = if best_pitch[0] > 0 && best_pitch[0] < (max_pitch >> 1) - 1 {
		let a = xcorr[best_pitch[0] - 1];
		let b = xcorr[best_pitch[0]];
		let c = xcorr[best_pitch[0] + 1];
		if c - a > 0.7 * (b - a) {
			1
		} else if a - c > 0.7 * (b - c) {
			-1
		} else {
			0
		}
	} else {
		0
	};
	(2 * best_pitch[0] as isize - offset) as usize
}
