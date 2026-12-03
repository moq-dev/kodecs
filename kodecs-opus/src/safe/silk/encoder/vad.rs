//! Voice activity detection, from silk/VAD.c and ana_filt_bank_1.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::VAD_N_BANDS;

/// `silk_VAD_state`.
#[derive(Clone, Debug, Default)]
pub(super) struct State {
	ana_state: [i32; 2],
	ana_state1: [i32; 2],
	ana_state2: [i32; 2],
	xnrg_subfr: [i32; VAD_N_BANDS],
	nrg_ratio_smth_q8: [i32; VAD_N_BANDS],
	hp_state: i16,
	nl: [i32; VAD_N_BANDS],
	inv_nl: [i32; VAD_N_BANDS],
	noise_level_bias: [i32; VAD_N_BANDS],
	counter: i32,
}

/// What [`State::analyze`] measures of a frame.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Activity {
	pub speech_activity_q8: i32,
	pub input_tilt_q15: i32,
	pub input_quality_bands_q15: [i32; VAD_N_BANDS],
}

impl State {
	/// `silk_VAD_Init`.
	pub fn new() -> Self {
		todo!("silk_VAD_Init")
	}

	/// `silk_VAD_GetSA_Q8`: the speech activity of `input`, one frame at `fs_khz`.
	pub fn analyze(&mut self, input: &[i16], fs_khz: usize) -> Activity {
		let _ = (input, fs_khz);
		todo!("silk_VAD_GetSA_Q8")
	}
}
