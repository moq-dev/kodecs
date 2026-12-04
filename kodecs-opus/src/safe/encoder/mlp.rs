//! The tonality analysis's small neural network, from libopus 1.6.1's src/mlp.c.
//! Copyright (c) 2008-2011 Octasic Inc. and 2012-2017 Jean-Marc Valin.

use crate::safe::celt::math::{max, min};

/// The widest layer.
pub(super) const MAX_NEURONS: usize = 32;

/// Weights are 8-bit integers in units of 1/128.
const WEIGHTS_SCALE: f32 = 1.0 / 128.0;

/// A fully connected layer.
pub(super) struct Dense {
	pub bias: &'static [i8],
	/// `inputs` rows of `neurons` weights.
	pub input_weights: &'static [i8],
	pub inputs: usize,
	pub neurons: usize,
	/// A sigmoid activation rather than tanh.
	pub sigmoid: bool,
}

/// A gated recurrent unit layer.
pub(super) struct Gru {
	/// The update gate's, reset gate's, and output's biases, in that order.
	pub bias: &'static [i8],
	/// `inputs` rows of `3 * neurons` weights, interleaved as the biases are.
	pub input_weights: &'static [i8],
	/// `neurons` rows of `3 * neurons` weights.
	pub recurrent_weights: &'static [i8],
	pub inputs: usize,
	pub neurons: usize,
}

/// A rational approximation of tanh, clamped to [-1, 1].
#[expect(clippy::excessive_precision, reason = "libopus's literals")]
fn tansig(x: f32) -> f32 {
	const N0: f32 = 952.528_015_14;
	const N1: f32 = 96.392_356_87;
	const N2: f32 = 0.608_630_42;
	const D0: f32 = 952.723_999_02;
	const D1: f32 = 413.368_011_47;
	const D2: f32 = 11.886_009_22;
	let x2 = x * x;
	let num = (N2 * x2 + N1) * x2 + N0;
	let den = (D2 * x2 + D1) * x2 + D0;
	let num = num * x / den;
	max(-1.0, min(1.0, num))
}

fn sigmoid(x: f32) -> f32 {
	0.5 + 0.5 * tansig(0.5 * x)
}

/// Add the product of `x` and the `rows` columns of `weights`, whose rows are `stride` apart,
/// to `out`.
fn gemm_accum(out: &mut [f32], weights: &[i8], rows: usize, stride: usize, x: &[f32]) {
	for (i, out) in out[..rows].iter_mut().enumerate() {
		for (j, &x) in x.iter().enumerate() {
			*out += f32::from(weights[j * stride + i]) * x;
		}
	}
}

impl Dense {
	/// Evaluate the layer on `input`, writing `neurons` values to `output`.
	pub fn compute(&self, output: &mut [f32], input: &[f32]) {
		let n = self.neurons;
		let output = &mut output[..n];
		for (out, &bias) in output.iter_mut().zip(self.bias) {
			*out = f32::from(bias);
		}
		gemm_accum(output, self.input_weights, n, n, &input[..self.inputs]);
		for out in output.iter_mut() {
			*out *= WEIGHTS_SCALE;
		}
		let activation = if self.sigmoid { sigmoid } else { tansig };
		for out in output.iter_mut() {
			*out = activation(*out);
		}
	}
}

impl Gru {
	/// Advance the `neurons` values of `state` by one step on `input`.
	pub fn compute(&self, state: &mut [f32], input: &[f32]) {
		let n = self.neurons;
		let stride = 3 * n;
		let input = &input[..self.inputs];
		let state = &mut state[..n];
		let gate = |offset: usize, recurrent: &[f32], out: &mut [f32; MAX_NEURONS]| {
			for (out, &bias) in out.iter_mut().zip(&self.bias[offset..offset + n]) {
				*out = f32::from(bias);
			}
			gemm_accum(out, &self.input_weights[offset..], n, stride, input);
			gemm_accum(out, &self.recurrent_weights[offset..], n, stride, recurrent);
		};

		let mut z = [0.0f32; MAX_NEURONS];
		gate(0, state, &mut z);
		for z in &mut z[..n] {
			*z = sigmoid(WEIGHTS_SCALE * *z);
		}

		let mut r = [0.0f32; MAX_NEURONS];
		gate(n, state, &mut r);
		for r in &mut r[..n] {
			*r = sigmoid(WEIGHTS_SCALE * *r);
		}

		let mut tmp = [0.0f32; MAX_NEURONS];
		for ((tmp, &s), &r) in tmp.iter_mut().zip(state.iter()).zip(&r) {
			*tmp = s * r;
		}
		let mut h = [0.0f32; MAX_NEURONS];
		gate(2 * n, &tmp[..n], &mut h);
		for ((s, &z), &h) in state.iter_mut().zip(&z).zip(&h) {
			*s = z * *s + (1.0 - z) * tansig(WEIGHTS_SCALE * h);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::super::mlp_data::{LAYER0, LAYER1, LAYER2};
	use super::*;

	#[test]
	fn tansig_tracks_tanh_and_saturates() {
		for i in -40..=40 {
			let x = i as f32 * 0.1;
			assert!((tansig(x) - x.tanh()).abs() < 2e-4, "tansig({x})");
		}
		assert_eq!(tansig(100.0), 1.0);
		assert_eq!(tansig(-100.0), -1.0);
		assert_eq!(sigmoid(0.0), 0.5);
	}

	/// Evaluate a layer in f64 straight from its definition, for an independent check.
	fn dense_reference(layer: &Dense, input: &[f32]) -> Vec<f64> {
		(0..layer.neurons)
			.map(|i| {
				let sum = f64::from(layer.bias[i])
					+ (0..layer.inputs)
						.map(|j| f64::from(layer.input_weights[j * layer.neurons + i]) * f64::from(input[j]))
						.sum::<f64>();
				let t = (sum / 128.0 * if layer.sigmoid { 0.5 } else { 1.0 }).tanh();
				if layer.sigmoid { 0.5 + 0.5 * t } else { t }
			})
			.collect()
	}

	#[test]
	fn layers_match_an_f64_reference() {
		let features: Vec<f32> = (0..25).map(|i| ((i as f32) * 0.7).sin()).collect();
		let mut hidden = [0.0f32; MAX_NEURONS];
		LAYER0.compute(&mut hidden, &features);
		for (got, want) in hidden.iter().zip(dense_reference(&LAYER0, &features)) {
			assert!((f64::from(*got) - want).abs() < 1e-3, "{got} vs {want}");
		}

		// A GRU step from a zero state, by its definition in f64.
		let mut state = [0.0f32; MAX_NEURONS];
		LAYER1.compute(&mut state, &hidden);
		let n = LAYER1.neurons;
		let gate = |offset: usize, i: usize| {
			f64::from(LAYER1.bias[offset + i])
				+ (0..LAYER1.inputs)
					.map(|j| f64::from(LAYER1.input_weights[j * 3 * n + offset + i]) * f64::from(hidden[j]))
					.sum::<f64>()
		};
		for (i, &got) in state[..n].iter().enumerate() {
			let z = 0.5 + 0.5 * (gate(0, i) / 256.0).tanh();
			let want = (1.0 - z) * (gate(2 * n, i) / 128.0).tanh();
			assert!((f64::from(got) - want).abs() < 1e-3, "neuron {i}: {got} vs {want}");
		}
		assert!(state[n..].iter().all(|&s| s == 0.0));

		let mut probs = [0.0f32; 2];
		LAYER2.compute(&mut probs, &state);
		for (got, want) in probs.iter().zip(dense_reference(&LAYER2, &state)) {
			assert!((f64::from(*got) - want).abs() < 1e-3, "{got} vs {want}");
		}
	}
}
