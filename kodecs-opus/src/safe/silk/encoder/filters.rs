//! The low-pass filter that smooths bandwidth switches, from silk/LP_variable_cutoff.c and
//! biquad_alt.c.
//! Copyright (c) 2006-2011 Skype Limited.

/// `silk_LP_state`.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct LpState {
	pub in_lp_state: [i32; 2],
	/// Mapped to a cutoff frequency.
	pub transition_frame_no: i32,
	/// Below 0 switches down, above 0 switches up, 0 does nothing.
	pub mode: i32,
	/// The rate before a bandwidth switching reset, or 0.
	pub saved_fs_khz: i32,
}

impl LpState {
	/// `silk_LP_variable_cutoff`: low-pass `frame` in place while a transition runs.
	pub fn filter(&mut self, frame: &mut [i16]) {
		let _ = frame;
		todo!("silk_LP_variable_cutoff")
	}
}
