//! SILK's float signal processing, from silk/float/SigProc_FLP.h and the float leaf functions:
//! autocorrelation_FLP.c, warped_autocorrelation_FLP.c, burg_modified_FLP.c, schur_FLP.c,
//! k2a_FLP.c, bwexpander_FLP.c, LPC_inv_pred_gain_FLP.c, LPC_analysis_filter_FLP.c,
//! LTP_analysis_filter_FLP.c, find_LTP_FLP.c, corrMatrix_FLP.c, residual_energy_FLP.c,
//! energy_FLP.c, inner_product_FLP.c, and apply_sine_window_FLP.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::super::{LTP_ORDER, MAX_LPC_ORDER, MAX_NB_SUBFR};

/// `silk_float2int`: round to nearest, ties to even, as `lrintf`.
pub(super) fn float2int(x: f32) -> i32 {
	crate::safe::math::float2int(x)
}

/// `silk_log2`: `3.32192809488736 * log10(x)`, in double precision, as a float.
pub(super) fn log2(x: f64) -> f32 {
	let _ = x;
	todo!("silk_log2")
}

/// `silk_sigmoid`.
pub(super) fn sigmoid(x: f32) -> f32 {
	let _ = x;
	todo!("silk_sigmoid")
}

/// `silk_short2float_array`.
pub(super) fn short2float(out: &mut [f32], input: &[i16]) {
	let _ = (out, input);
	todo!("silk_short2float_array")
}

/// `silk_float2short_array`: round and saturate.
pub(super) fn float2short(out: &mut [i16], input: &[f32]) {
	let _ = (out, input);
	todo!("silk_float2short_array")
}

/// `silk_inner_product_FLP` over `a.len()` samples, accumulated in double precision.
pub(super) fn inner_product(a: &[f32], b: &[f32]) -> f64 {
	let _ = (a, b);
	todo!("silk_inner_product_FLP")
}

/// `silk_energy_FLP`, accumulated in double precision.
pub(super) fn energy(x: &[f32]) -> f64 {
	let _ = x;
	todo!("silk_energy_FLP")
}

/// `silk_autocorrelation_FLP`: `results.len()` correlation taps of `input`.
pub(super) fn autocorrelation(results: &mut [f32], input: &[f32]) {
	let _ = (results, input);
	todo!("silk_autocorrelation_FLP")
}

/// `silk_warped_autocorrelation_FLP`: `corr.len()` taps (an even order, plus one).
pub(super) fn warped_autocorrelation(corr: &mut [f32], input: &[f32], warping: f32) {
	let _ = (corr, input, warping);
	todo!("silk_warped_autocorrelation_FLP")
}

/// `silk_schur_FLP`: reflection coefficients of order `refl.len()` from `auto_corr` (one
/// longer), returning the residual energy.
pub(super) fn schur(refl: &mut [f32], auto_corr: &[f32]) -> f32 {
	let _ = (refl, auto_corr);
	todo!("silk_schur_FLP")
}

/// `silk_k2a_FLP`: prediction coefficients from reflection coefficients of the same order.
pub(super) fn k2a(a: &mut [f32], rc: &[f32]) {
	let _ = (a, rc);
	todo!("silk_k2a_FLP")
}

/// `silk_bwexpander_FLP`: chirp `ar` by `chirp`.
pub(super) fn bwexpander(ar: &mut [f32], chirp: f32) {
	let _ = (ar, chirp);
	todo!("silk_bwexpander_FLP")
}

/// Which half of a sine window [`apply_sine_window`] uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Window {
	/// Type 1: from 0 to pi/2.
	Rising,
	/// Type 2: from pi/2 to pi.
	Falling,
}

/// `silk_apply_sine_window_FLP` over `out.len()` samples, a multiple of 4.
pub(super) fn apply_sine_window(out: &mut [f32], input: &[f32], window: Window) {
	let _ = (out, input, window);
	todo!("silk_apply_sine_window_FLP")
}

/// `silk_LPC_analysis_filter_FLP`: the residual of `s` under `pred_coef` (order 6, 8, 10,
/// 12, or 16) into `r` (`r.len()` samples), zeroing the first `pred_coef.len()`.
pub(super) fn lpc_analysis_filter(r: &mut [f32], pred_coef: &[f32], s: &[f32]) {
	let _ = (r, pred_coef, s);
	todo!("silk_LPC_analysis_filter_FLP")
}

/// `silk_LPC_inverse_pred_gain_FLP`: the inverse prediction gain of `a`, or 0 if unstable.
pub(super) fn lpc_inverse_pred_gain(a: &[f32]) -> f32 {
	let _ = a;
	todo!("silk_LPC_inverse_pred_gain_FLP")
}

/// `silk_burg_modified_FLP`: prediction coefficients of order `a.len()` from `nb_subfr`
/// stacked subframes of `subfr_length` samples (each including `a.len()` preceding samples),
/// returning the residual energy.
pub(super) fn burg_modified(a: &mut [f32], x: &[f32], min_inv_gain: f32, subfr_length: usize, nb_subfr: usize) -> f32 {
	let _ = (a, x, min_inv_gain, subfr_length, nb_subfr);
	todo!("silk_burg_modified_FLP")
}

/// `silk_LTP_analysis_filter_FLP`, with C's input pointer at `x[start]`: the long-term
/// prediction residual of each subframe, with `pre_length` preceding samples, scaled by its
/// inverse gain.
#[allow(clippy::too_many_arguments, reason = "mirrors the C function")]
pub(super) fn ltp_analysis_filter(
	ltp_res: &mut [f32],
	x: &[f32],
	start: usize,
	b: &[f32; LTP_ORDER * MAX_NB_SUBFR],
	pitch_l: &[i32; MAX_NB_SUBFR],
	inv_gains: &[f32; MAX_NB_SUBFR],
	subfr_length: usize,
	nb_subfr: usize,
	pre_length: usize,
) {
	let _ = (ltp_res, x, start, b, pitch_l, inv_gains, subfr_length, nb_subfr, pre_length);
	todo!("silk_LTP_analysis_filter_FLP")
}

/// `silk_find_LTP_FLP`, with C's residual pointer at `r[start]`: the correlation matrices and
/// vectors that weight LTP quantization, per subframe.
pub(super) fn find_ltp(
	xx: &mut [f32; MAX_NB_SUBFR * LTP_ORDER * LTP_ORDER],
	x_x: &mut [f32; MAX_NB_SUBFR * LTP_ORDER],
	r: &[f32],
	start: usize,
	lag: &[i32; MAX_NB_SUBFR],
	subfr_length: usize,
	nb_subfr: usize,
) {
	let _ = (xx, x_x, r, start, lag, subfr_length, nb_subfr);
	todo!("silk_find_LTP_FLP")
}

/// `silk_residual_energy_FLP`: the residual energy of each subframe of `x` (each preceded by
/// `lpc_order` samples) under each half's coefficients, times its squared gain.
pub(super) fn residual_energy(
	nrgs: &mut [f32; MAX_NB_SUBFR],
	x: &[f32],
	a: &[[f32; MAX_LPC_ORDER]; 2],
	gains: &[f32; MAX_NB_SUBFR],
	subfr_length: usize,
	nb_subfr: usize,
	lpc_order: usize,
) {
	let _ = (nrgs, x, a, gains, subfr_length, nb_subfr, lpc_order);
	todo!("silk_residual_energy_FLP")
}
