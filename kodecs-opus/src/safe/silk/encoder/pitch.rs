//! Pitch estimation, from silk/float/pitch_analysis_core_FLP.c, with the fixed-point
//! resamplers it uses from silk/resampler_down2.c and resampler_down2_3.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::super::MAX_NB_SUBFR;

/// The pitch estimate of a voiced frame.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Pitch {
	/// Each subframe's lag in samples.
	pub lags: [i32; MAX_NB_SUBFR],
	pub lag_index: i16,
	pub contour_index: i8,
}

/// `silk_pitch_analysis_core_FLP` on `frame` (`PE_FRAME_LENGTH_MS * fs_khz` samples): the
/// pitch of a voiced frame, or `None` for an unvoiced one (where C zeroes the lags and
/// indices). `ltp_corr` holds the previous frame's normalized correlation and receives this
/// frame's; `prev_lag` is the previous frame's last lag, or 0 if unvoiced. `complexity` is
/// 0 to 2.
#[allow(clippy::too_many_arguments, reason = "mirrors the C function")]
pub(super) fn analyze(
	frame: &[f32],
	ltp_corr: &mut f32,
	prev_lag: i32,
	search_thres1: f32,
	search_thres2: f32,
	fs_khz: usize,
	complexity: usize,
	nb_subfr: usize,
) -> Option<Pitch> {
	let _ = (frame, ltp_corr, prev_lag, search_thres1, search_thres2, fs_khz, complexity, nb_subfr);
	todo!("silk_pitch_analysis_core_FLP")
}
