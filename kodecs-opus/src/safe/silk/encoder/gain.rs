//! Gain quantization, from silk/gain_quant.c's encoder half.
//! Copyright (c) 2006-2011 Skype Limited.

/// `silk_gains_quant`: quantize each subframe's gain in `gain_q16` (in place, to the
/// dequantized gain) into `ind`, tracking the previous index `prev_ind`.
pub(super) fn quantize(ind: &mut [i8], gain_q16: &mut [i32], prev_ind: &mut i8, conditional: bool) {
	let _ = (ind, gain_q16, prev_ind, conditional);
	todo!("silk_gains_quant")
}

/// `silk_gains_ID`: a unique identifier of a gain index vector.
pub(super) fn id(ind: &[i8]) -> i32 {
	let _ = ind;
	todo!("silk_gains_ID")
}
