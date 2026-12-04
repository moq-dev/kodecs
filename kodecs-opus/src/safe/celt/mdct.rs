//! The forward MDCT and the inverse with windowed overlap-add, ported from libopus 1.6.1's
//! celt/mdct.c.
//! Copyright (c) 2007-2008 CSIRO, 2007-2008 Xiph.Org Foundation.

use super::fft::{fft_impl, Cpx};
use super::tables::{FFT_STATES, MDCT_TWIDDLES, WINDOW};
use super::OVERLAP;

/// The longest MDCT, whose halvings the shorter block sizes are.
const MAX_N: usize = 1920;

/// Inverse-transform the `(1920 >> shift) / 2` coefficients `input[0], input[stride], ...` into
/// `out`, mirroring the overlap for TDAC against the old `out[..OVERLAP / 2]`.
///
/// Writes `out[..OVERLAP / 2 + n / 4 * 2]`, as libopus's `clt_mdct_backward` does.
pub(super) fn backward(input: &[f32], stride: usize, out: &mut [f32], shift: usize) {
	let mut n = MAX_N;
	let mut trig = &MDCT_TWIDDLES[..];
	for _ in 0..shift {
		n >>= 1;
		trig = &trig[n..];
	}
	let n2 = n >> 1;
	let n4 = n >> 2;
	let state = &FFT_STATES[shift];

	// Pre-rotate, storing in bit-reversed order with real and imaginary swapped, since this
	// runs a forward FFT where an inverse one belongs.
	let mut scratch = [Cpx::default(); MAX_N / 4];
	for i in 0..n4 {
		let rev = state.bitrev[i] as usize;
		let x1 = input[2 * stride * i];
		let x2 = input[stride * (n2 - 1 - 2 * i)];
		let yr = x2 * trig[i] + x1 * trig[n4 + i];
		let yi = x1 * trig[i] - x2 * trig[n4 + i];
		scratch[rev] = Cpx { r: yi, i: yr };
	}
	let scratch = &mut scratch[..n4];
	fft_impl(state, scratch);

	// Post-rotate from both ends at once, in place. When n4 is odd the middle pair is
	// computed twice, the second time from the first's output.
	for i in 0..(n4 + 1) >> 1 {
		let (p0, p1) = (i, n4 - 1 - i);
		let (re, im) = (scratch[p0].i, scratch[p0].r);
		let (t0, t1) = (trig[i], trig[n4 + i]);
		let yr = re * t0 + im * t1;
		let yi = re * t1 - im * t0;
		let (re, im) = (scratch[p1].i, scratch[p1].r);
		scratch[p0].r = yr;
		scratch[p1].i = yi;
		let (t0, t1) = (trig[n4 - i - 1], trig[n2 - i - 1]);
		let yr = re * t0 + im * t1;
		let yi = re * t1 - im * t0;
		scratch[p1].r = yr;
		scratch[p0].i = yi;
	}
	let (pairs, _) = out[OVERLAP / 2..OVERLAP / 2 + n2].as_chunks_mut::<2>();
	for (pair, value) in pairs.iter_mut().zip(scratch.iter()) {
		*pair = [value.r, value.i];
	}

	// Mirror on both sides for TDAC.
	let windows = WINDOW.iter().zip(WINDOW.iter().rev()).take(OVERLAP / 2);
	for (front, (&w1, &w2)) in windows.enumerate() {
		let back = OVERLAP - 1 - front;
		let x1 = out[back];
		let x2 = out[front];
		out[front] = x2 * w2 - x1 * w1;
		out[back] = x2 * w1 + x1 * w2;
	}
}

/// Window and transform the `(1920 >> shift) / 2 + OVERLAP` samples of `input` into
/// `(1920 >> shift) / 2` coefficients at `out[0], out[stride], ...`, scaled by `4 / N`, as
/// libopus's `clt_mdct_forward` does.
pub(super) fn forward(input: &[f32], out: &mut [f32], shift: usize, stride: usize) {
	let mut n = MAX_N;
	let mut trig = &MDCT_TWIDDLES[..];
	for _ in 0..shift {
		n >>= 1;
		trig = &trig[n..];
	}
	let n2 = n >> 1;
	let n4 = n >> 2;
	let state = &FFT_STATES[shift];

	// Consider the input as four blocks [a, b, c, d]: window, shuffle, and fold them.
	let mut folded = [0.0f32; MAX_N / 2];
	let edge = OVERLAP.div_ceil(4);
	for i in 0..n4 {
		let x1 = OVERLAP / 2 + 2 * i;
		let x2 = n2 - 1 + OVERLAP / 2 - 2 * i;
		let (re, im) = if i < edge {
			// The real part is -d-cR, the imaginary -b+aR.
			let w1 = WINDOW[OVERLAP / 2 + 2 * i];
			let w2 = WINDOW[OVERLAP / 2 - 1 - 2 * i];
			(
				input[x1 + n2] * w2 + input[x2] * w1,
				input[x1] * w1 - input[x2 - n2] * w2,
			)
		} else if i < n4 - edge {
			// The real part is a-bR, the imaginary -c-dR, unwindowed.
			(input[x2], input[x1])
		} else {
			let k = i - (n4 - edge);
			let w1 = WINDOW[2 * k];
			let w2 = WINDOW[OVERLAP - 1 - 2 * k];
			(
				-(input[x1 - n2] * w1) + input[x2] * w2,
				input[x1] * w2 + input[x2 + n2] * w1,
			)
		};
		folded[2 * i] = re;
		folded[2 * i + 1] = im;
	}

	// Pre-rotate and scale, in bit-reversed order for the FFT.
	let mut scratch = [Cpx::default(); MAX_N / 4];
	for i in 0..n4 {
		let (t0, t1) = (trig[i], trig[n4 + i]);
		let (re, im) = (folded[2 * i], folded[2 * i + 1]);
		let yr = re * t0 - im * t1;
		let yi = im * t0 + re * t1;
		scratch[state.bitrev[i] as usize] = Cpx {
			r: yr * state.scale,
			i: yi * state.scale,
		};
	}
	let scratch = &mut scratch[..n4];
	fft_impl(state, scratch);

	// Post-rotate, writing from both ends.
	for (i, value) in scratch.iter().enumerate() {
		let (t0, t1) = (trig[i], trig[n4 + i]);
		out[2 * stride * i] = value.i * t1 - value.r * t0;
		out[stride * (n2 - 1) - 2 * stride * i] = value.r * t1 + value.i * t0;
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// With no history and the window's power-complementary halves, two back-to-back blocks
	/// reconstruct the overlap region of a naive f64 inverse MDCT up to float rounding.
	#[test]
	fn matches_a_naive_inverse_mdct() {
		for shift in 0..4 {
			let n = MAX_N >> shift;
			let n2 = n / 2;
			let coefficients: Vec<f32> = (0..n2)
				.map(|k| ((k as f32) * 0.173).sin() / (1.0 + k as f32 * 0.01))
				.collect();
			let mut out = vec![0.0f32; OVERLAP / 2 + n2];
			backward(&coefficients, 1, &mut out, shift);

			// libopus's inverse MDCT of length n, without its factor of two, folded around the
			// window as its TDAC step does.
			let naive = |t: usize| -> f64 {
				let n0 = n2 as f64 / 2.0 + 0.5;
				(0..n2)
					.map(|k| {
						let phase = std::f64::consts::PI / n2 as f64 * (t as f64 + n0) * (k as f64 + 0.5);
						f64::from(coefficients[k]) * phase.cos()
					})
					.sum()
			};
			let scale = coefficients.iter().map(|c| f64::from(c.abs())).sum::<f64>();
			// Past the overlap, out holds the unwindowed second half of the time-aliased output.
			let mut max_error = 0.0f64;
			for (t, &sample) in out.iter().enumerate().skip(OVERLAP) {
				let expected = naive(t - OVERLAP / 2 + n2 / 2);
				max_error = max_error.max((f64::from(sample) - expected).abs());
			}
			assert!(
				max_error < 1e-4 * scale,
				"shift {shift}: error {max_error} against scale {scale}"
			);
		}
	}
}
