//! Mid/side stereo encoding, from silk/stereo_LR_to_MS.c, stereo_find_predictor.c,
//! stereo_quant_pred.c, and stereo_encode_pred.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::super::MAX_FRAMES_PER_PACKET;
use super::range;

/// `stereo_enc_state`.
#[derive(Clone, Debug, Default)]
pub(super) struct State {
	pub pred_prev_q13: [i16; 2],
	pub s_mid: [i16; 2],
	pub s_side: [i16; 2],
	pub mid_side_amp_q0: [i32; 4],
	pub smth_width_q14: i16,
	pub width_prev_q14: i16,
	pub silent_side_len: i16,
	/// Each frame's predictor indices.
	pub pred_ix: [[[i8; 3]; 2]; MAX_FRAMES_PER_PACKET],
	/// Each frame's flag that only the mid channel is coded.
	pub mid_only_flags: [bool; MAX_FRAMES_PER_PACKET],
}

impl State {
	/// `silk_stereo_LR_to_MS` for frame `frame` of the packet: convert `x1` and `x2` (each
	/// `frame_length + 2` samples, from C's `x1 - 2`) from left/right to mid/side in place,
	/// writing [`Self::pred_ix`] and [`Self::mid_only_flags`] for the frame and splitting
	/// `total_rate_bps` into `mid_side_rates_bps`.
	#[allow(clippy::too_many_arguments, reason = "mirrors the C function")]
	pub fn lr_to_ms(
		&mut self,
		x1: &mut [i16],
		x2: &mut [i16],
		frame: usize,
		mid_side_rates_bps: &mut [i32; 2],
		total_rate_bps: i32,
		prev_speech_act_q8: i32,
		to_mono: bool,
		fs_khz: usize,
		frame_length: usize,
	) {
		let _ = (
			x1,
			x2,
			frame,
			mid_side_rates_bps,
			total_rate_bps,
			prev_speech_act_q8,
			to_mono,
			fs_khz,
			frame_length,
		);
		todo!("silk_stereo_LR_to_MS")
	}
}

/// `silk_stereo_encode_pred`.
pub(super) fn encode_pred(range: &mut range::Encoder<'_>, ix: &[[i8; 3]; 2]) {
	let _ = (range, ix);
	todo!("silk_stereo_encode_pred")
}

/// `silk_stereo_encode_mid_only`.
pub(super) fn encode_mid_only(range: &mut range::Encoder<'_>, mid_only: bool) {
	let _ = (range, mid_only);
	todo!("silk_stereo_encode_mid_only")
}
