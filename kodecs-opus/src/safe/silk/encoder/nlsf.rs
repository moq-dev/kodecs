//! NLSF analysis and quantization, from silk/A2NLSF.c, NLSF_encode.c, NLSF_del_dec_quant.c,
//! NLSF_VQ.c, NLSF_VQ_weights_laroia.c, process_NLSFs.c, interpolate.c, and the NLSF
//! wrappers in silk/float/wrappers_FLP.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::super::channel::Indices;
use super::super::MAX_LPC_ORDER;
use super::Config;

/// `silk_A2NLSF_FLP`: convert prediction coefficients `ar` to NLSFs in Q15, of the same order.
pub(super) fn a2nlsf(nlsf_q15: &mut [i16], ar: &[f32]) {
	let _ = (nlsf_q15, ar);
	todo!("silk_A2NLSF_FLP")
}

/// `silk_NLSF2A_FLP`: convert NLSFs in Q15 to prediction coefficients of the same order.
pub(super) fn nlsf2a(ar: &mut [f32], nlsf_q15: &[i16]) {
	let _ = (ar, nlsf_q15);
	todo!("silk_NLSF2A_FLP")
}

/// `silk_interpolate`: `out = x0 + (x1 - x0) * ifact_q2 / 4`.
pub(super) fn interpolate(out: &mut [i16], x0: &[i16], x1: &[i16], ifact_q2: i32) {
	let _ = (out, x0, x1, ifact_q2);
	todo!("silk_interpolate")
}

/// `silk_process_NLSFs_FLP`: limit, stabilize, and quantize `nlsf_q15` (in place, to the
/// quantized NLSFs), writing the NLSF indices and the prediction coefficients for each frame
/// half.
pub(super) fn process_nlsfs(
	config: &Config,
	indices: &mut Indices,
	speech_activity_q8: i32,
	pred_coef: &mut [[f32; MAX_LPC_ORDER]; 2],
	nlsf_q15: &mut [i16; MAX_LPC_ORDER],
	prev_nlsf_q15: &[i16; MAX_LPC_ORDER],
) {
	let _ = (config, indices, speech_activity_q8, pred_coef, nlsf_q15, prev_nlsf_q15);
	todo!("silk_process_NLSFs_FLP")
}
