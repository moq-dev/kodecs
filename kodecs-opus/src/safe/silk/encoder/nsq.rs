//! Noise shaping quantization, from silk/NSQ.c, NSQ_del_dec.c, NSQ.h, and
//! silk/float/wrappers_FLP.c's `silk_NSQ_wrapper_FLP`.
//! Copyright (c) 2006-2011 Skype Limited.

use super::super::channel::Indices;
use super::super::{MAX_FRAME_LENGTH, MAX_LPC_ORDER, MAX_SUB_FRAME_LENGTH};
use super::{Config, FrameControl, MAX_SHAPE_LPC_ORDER};

/// `NSQ_LPC_BUF_LENGTH`.
const LPC_BUF_LENGTH: usize = MAX_LPC_ORDER;

/// `silk_nsq_state`.
#[derive(Clone, Debug)]
pub(super) struct State {
	pub xq: [i16; 2 * MAX_FRAME_LENGTH],
	pub s_ltp_shp_q14: [i32; 2 * MAX_FRAME_LENGTH],
	pub s_lpc_q14: [i32; MAX_SUB_FRAME_LENGTH + LPC_BUF_LENGTH],
	pub s_ar2_q14: [i32; MAX_SHAPE_LPC_ORDER],
	pub s_lf_ar_shp_q14: i32,
	pub s_diff_shp_q14: i32,
	pub lag_prev: i32,
	pub s_ltp_buf_idx: i32,
	pub s_ltp_shp_buf_idx: i32,
	pub rand_seed: i32,
	pub prev_gain_q16: i32,
	pub rewhite_flag: bool,
}

impl State {
	/// The all-zero state C's memset leaves.
	pub fn new() -> Self {
		Self {
			xq: [0; 2 * MAX_FRAME_LENGTH],
			s_ltp_shp_q14: [0; 2 * MAX_FRAME_LENGTH],
			s_lpc_q14: [0; MAX_SUB_FRAME_LENGTH + LPC_BUF_LENGTH],
			s_ar2_q14: [0; MAX_SHAPE_LPC_ORDER],
			s_lf_ar_shp_q14: 0,
			s_diff_shp_q14: 0,
			lag_prev: 0,
			s_ltp_buf_idx: 0,
			s_ltp_shp_buf_idx: 0,
			rand_seed: 0,
			prev_gain_q16: 0,
			rewhite_flag: false,
		}
	}
}

/// `silk_NSQ_wrapper_FLP`: convert the float frame parameters to fixed point and quantize the
/// frame `x` (`config.frame_length` samples) into `pulses`, with the plain or
/// delayed-decision quantizer as `config.n_states_delayed_decision` and `config.warping_q16`
/// select.
pub(super) fn quantize(
	config: &Config,
	control: &FrameControl,
	indices: &mut Indices,
	nsq: &mut State,
	pulses: &mut [i8; MAX_FRAME_LENGTH],
	x: &[f32],
) {
	let _ = (config, control, indices, nsq, pulses, x);
	todo!("silk_NSQ_wrapper_FLP")
}
