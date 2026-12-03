//! LTP gain quantization, from silk/quant_LTP_gains.c, VQ_WMat_EC.c, and
//! silk/float/wrappers_FLP.c's `silk_quant_LTP_gains_FLP`.
//! Copyright (c) 2006-2011 Skype Limited.

use super::super::{LTP_ORDER, MAX_NB_SUBFR};

/// What [`quantize`] chose.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Quantized {
	/// Each subframe's codebook index.
	pub cbk_index: [i8; MAX_NB_SUBFR],
	/// The codebook: 0 to 2.
	pub periodicity_index: usize,
	/// The LTP prediction gain in dB.
	pub pred_gain_db: f32,
}

/// `silk_quant_LTP_gains_FLP`: quantize the LTP coefficients `b` in place, given the
/// correlations `find_ltp` measured, tracking the cumulative gain `sum_log_gain_q7`.
pub(super) fn quantize(
	b: &mut [f32; MAX_NB_SUBFR * LTP_ORDER],
	sum_log_gain_q7: &mut i32,
	xx: &[f32; MAX_NB_SUBFR * LTP_ORDER * LTP_ORDER],
	x_x: &[f32; MAX_NB_SUBFR * LTP_ORDER],
	subfr_len: usize,
	nb_subfr: usize,
) -> Quantized {
	let _ = (b, sum_log_gain_q7, xx, x_x, subfr_len, nb_subfr);
	todo!("silk_quant_LTP_gains_FLP")
}
