//! Mid/side stereo encoding, from silk/stereo_LR_to_MS.c, stereo_find_predictor.c,
//! stereo_quant_pred.c, and stereo_encode_pred.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::super::fixed::{
	div32_varq, limit, rshift_round, sat16, smlabb, smlawb, smulbb, smulwb, sqrt_approx, sum_sqr_shift,
};
use super::super::tables::{
	STEREO_ONLY_CODE_MID_ICDF, STEREO_PRED_JOINT_ICDF, STEREO_PRED_QUANT_Q13, UNIFORM3_ICDF, UNIFORM5_ICDF,
};
use super::super::{MAX_FRAMES_PER_PACKET, MAX_FRAME_LENGTH};
use super::{range, LA_SHAPE_MS};

/// `STEREO_QUANT_SUB_STEPS`: levels between two table entries.
const QUANT_SUB_STEPS: usize = 5;
/// `SILK_FIX_CONST(0.5 / STEREO_QUANT_SUB_STEPS, 16)`.
const HALF_SUB_STEP_Q16: i32 = 6554;
/// `STEREO_INTERP_LEN_MS`: how long the predictors and width interpolate from the previous frame's.
const INTERP_LEN_MS: usize = 8;
/// `SILK_FIX_CONST(STEREO_RATIO_SMOOTH_COEF, 16)`, for 20 ms frames.
const RATIO_SMOOTH_COEF_Q16: i32 = 655;
/// `SILK_FIX_CONST(STEREO_RATIO_SMOOTH_COEF / 2, 16)`, for 10 ms frames.
const RATIO_SMOOTH_COEF_10_MS_Q16: i32 = 328;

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
		mut total_rate_bps: i32,
		prev_speech_act_q8: i32,
		to_mono: bool,
		fs_khz: usize,
		frame_length: usize,
	) {
		let fs_khz_i32 = fs_khz as i32;
		// `x1` becomes the mid signal in place.
		let mid = &mut x1[..frame_length + 2];
		let mut side = [0i16; MAX_FRAME_LENGTH + 2];
		for n in 0..frame_length + 2 {
			let sum = i32::from(mid[n]) + i32::from(x2[n]);
			let diff = i32::from(mid[n]) - i32::from(x2[n]);
			mid[n] = rshift_round(sum, 1) as i16;
			side[n] = sat16(rshift_round(diff, 1));
		}

		// Buffering.
		mid[..2].copy_from_slice(&self.s_mid);
		side[..2].copy_from_slice(&self.s_side);
		self.s_mid.copy_from_slice(&mid[frame_length..frame_length + 2]);
		self.s_side.copy_from_slice(&side[frame_length..frame_length + 2]);

		// Low- and high-pass filter the mid and side signals.
		let mut lp_mid = [0i16; MAX_FRAME_LENGTH];
		let mut hp_mid = [0i16; MAX_FRAME_LENGTH];
		let mut lp_side = [0i16; MAX_FRAME_LENGTH];
		let mut hp_side = [0i16; MAX_FRAME_LENGTH];
		for n in 0..frame_length {
			let sum = rshift_round(
				(i32::from(mid[n]) + i32::from(mid[n + 2])) + (i32::from(mid[n + 1]) << 1),
				2,
			);
			lp_mid[n] = sum as i16;
			hp_mid[n] = (i32::from(mid[n + 1]) - sum) as i16;
		}
		for n in 0..frame_length {
			let sum = rshift_round(
				(i32::from(side[n]) + i32::from(side[n + 2])) + (i32::from(side[n + 1]) << 1),
				2,
			);
			lp_side[n] = sum as i16;
			hp_side[n] = (i32::from(side[n + 1]) - sum) as i16;
		}

		// Find energies and predictors.
		let is_10_ms_frame = frame_length == 10 * fs_khz;
		let smooth_coef_q16 = if is_10_ms_frame {
			RATIO_SMOOTH_COEF_10_MS_Q16
		} else {
			RATIO_SMOOTH_COEF_Q16
		};
		let smooth_coef_q16 = smulwb(smulbb(prev_speech_act_q8, prev_speech_act_q8), smooth_coef_q16);

		let (amp_lp, amp_hp) = self.mid_side_amp_q0.split_at_mut(2);
		let (lp_ratio_q14, lp_pred_q13) = find_predictor(
			&lp_mid[..frame_length],
			&lp_side[..frame_length],
			amp_lp.try_into().expect("two norms"),
			smooth_coef_q16,
		);
		let (hp_ratio_q14, hp_pred_q13) = find_predictor(
			&hp_mid[..frame_length],
			&hp_side[..frame_length],
			amp_hp.try_into().expect("two norms"),
			smooth_coef_q16,
		);
		let mut pred_q13 = [lp_pred_q13, hp_pred_q13];
		// The ratio of the norms of the residual and mid signals.
		let frac_q16 = smlabb(hp_ratio_q14, lp_ratio_q14, 3).min(1 << 16);

		// Split the bitrate between mid and side, possibly reducing the stereo width.
		// Subtract the approximate rate of the stereo parameters.
		total_rate_bps -= if is_10_ms_frame { 1200 } else { 600 };
		total_rate_bps = total_rate_bps.max(1);
		let min_mid_rate_bps = smlabb(2000, fs_khz_i32, 600);
		// By default, 8 parts for mid and 5 + 3 * frac for side.
		let frac_3_q16 = 3 * frac_q16;
		mid_side_rates_bps[0] = div32_varq(total_rate_bps, ((8 + 5) << 16) + frac_3_q16, 16 + 3);
		let mut width_q14;
		if mid_side_rates_bps[0] < min_mid_rate_bps {
			mid_side_rates_bps[0] = min_mid_rate_bps;
			mid_side_rates_bps[1] = total_rate_bps - mid_side_rates_bps[0];
			// width = 4 * (2 * side_rate - min_rate) / ((1 + 3 * frac) * min_rate)
			width_q14 = div32_varq(
				(mid_side_rates_bps[1] << 1) - min_mid_rate_bps,
				smulwb((1 << 16) + frac_3_q16, min_mid_rate_bps),
				14 + 2,
			);
			width_q14 = limit(width_q14, 0, 1 << 14);
		} else {
			mid_side_rates_bps[1] = total_rate_bps - mid_side_rates_bps[0];
			width_q14 = 1 << 14;
		}

		// Smoother.
		let smth_width_q14 = i32::from(self.smth_width_q14);
		self.smth_width_q14 = smlawb(smth_width_q14, width_q14 - smth_width_q14, smooth_coef_q16) as i16;
		let smth_width_q14 = i32::from(self.smth_width_q14);

		// At very low bitrates or for nearly amplitude panned input, code panned mono.
		let ix = &mut self.pred_ix[frame];
		let mut mid_only = false;
		let scale_down = |pred_q13: &mut [i32; 2]| {
			for pred in pred_q13 {
				*pred = smulbb(smth_width_q14, *pred) >> 14;
			}
		};
		if to_mono {
			// The last frame before a stereo to mono switch: collapse the width.
			width_q14 = 0;
			pred_q13 = [0; 2];
			quant_pred(&mut pred_q13, ix);
		} else if self.width_prev_q14 == 0
			&& (8 * total_rate_bps < 13 * min_mid_rate_bps || smulwb(frac_q16, smth_width_q14) < 819)
		{
			// Panned mono, the previous frame having zero width already.
			scale_down(&mut pred_q13);
			quant_pred(&mut pred_q13, ix);
			width_q14 = 0;
			pred_q13 = [0; 2];
			mid_side_rates_bps[0] = total_rate_bps;
			mid_side_rates_bps[1] = 0;
			mid_only = true;
		} else if self.width_prev_q14 != 0
			&& (8 * total_rate_bps < 11 * min_mid_rate_bps || smulwb(frac_q16, smth_width_q14) < 328)
		{
			// A transition to zero width.
			scale_down(&mut pred_q13);
			quant_pred(&mut pred_q13, ix);
			width_q14 = 0;
			pred_q13 = [0; 2];
		} else if smth_width_q14 > 15565 {
			// Full width.
			quant_pred(&mut pred_q13, ix);
			width_q14 = 1 << 14;
		} else {
			// Reduced width.
			scale_down(&mut pred_q13);
			quant_pred(&mut pred_q13, ix);
			width_q14 = smth_width_q14;
		}

		// Keep coding the side channel until its tapered output has been sent.
		if mid_only {
			self.silent_side_len =
				(i32::from(self.silent_side_len) + frame_length as i32 - (INTERP_LEN_MS * fs_khz) as i32) as i16;
			if i32::from(self.silent_side_len) < (LA_SHAPE_MS * fs_khz) as i32 {
				mid_only = false;
			} else {
				// Limited to avoid wrapping.
				self.silent_side_len = 10000;
			}
		} else {
			self.silent_side_len = 0;
		}
		self.mid_only_flags[frame] = mid_only;

		if !mid_only && mid_side_rates_bps[1] < 1 {
			mid_side_rates_bps[1] = 1;
			mid_side_rates_bps[0] = 1.max(total_rate_bps - mid_side_rates_bps[1]);
		}

		// Interpolate the predictors and subtract the prediction from the side channel.
		let interp_len = INTERP_LEN_MS * fs_khz;
		let pred_prev_q13 = self.pred_prev_q13.map(i32::from);
		let width_prev_q14 = i32::from(self.width_prev_q14);
		let mut pred0_q13 = -pred_prev_q13[0];
		let mut pred1_q13 = -pred_prev_q13[1];
		let mut w_q24 = width_prev_q14 << 10;
		let denom_q16 = (1 << 16) / interp_len as i32;
		let delta0_q13 = -rshift_round(smulbb(pred_q13[0] - pred_prev_q13[0], denom_q16), 16);
		let delta1_q13 = -rshift_round(smulbb(pred_q13[1] - pred_prev_q13[1], denom_q16), 16);
		let deltaw_q24 = smulwb(width_q14 - width_prev_q14, denom_q16) << 10;
		for n in 0..frame_length {
			if n < interp_len {
				pred0_q13 += delta0_q13;
				pred1_q13 += delta1_q13;
				w_q24 += deltaw_q24;
			} else if n == interp_len {
				pred0_q13 = -pred_q13[0];
				pred1_q13 = -pred_q13[1];
				w_q24 = width_q14 << 10;
			}
			let m = |i: usize| i32::from(mid[n + i]);
			// Q11.
			let sum = ((m(0) + m(2)) + (m(1) << 1)) << 9;
			// Q8.
			let sum = smlawb(smulwb(w_q24, side[n + 1].into()), sum, pred0_q13);
			let sum = smlawb(sum, m(1) << 11, pred1_q13);
			// C's `x2[n - 1]`.
			x2[n + 1] = sat16(rshift_round(sum, 8));
		}
		self.pred_prev_q13 = [pred_q13[0] as i16, pred_q13[1] as i16];
		self.width_prev_q14 = width_q14 as i16;
	}
}

/// `silk_stereo_find_predictor`: the least-squares predictor of `y` from `x` in Q13, after the
/// ratio of the smoothed residual and basis norms in Q14, updating those norms in `mid_res_amp_q0`.
fn find_predictor(x: &[i16], y: &[i16], mid_res_amp_q0: &mut [i32; 2], smooth_coef_q16: i32) -> (i32, i32) {
	let (mut nrgx, scale1) = sum_sqr_shift(x);
	let (mut nrgy, scale2) = sum_sqr_shift(y);
	let mut scale = scale1.max(scale2);
	// Make it even.
	scale += scale & 1;
	nrgy >>= scale - scale2;
	nrgx >>= scale - scale1;
	nrgx = nrgx.max(1);
	// `silk_inner_prod_aligned_scale`.
	let corr = x
		.iter()
		.zip(y)
		.fold(0i32, |sum, (&a, &b)| sum + (smulbb(a.into(), b.into()) >> scale));
	let pred_q13 = limit(div32_varq(corr, nrgx, 13), -(1 << 14), 1 << 14);
	let pred2_q10 = smulwb(pred_q13, pred_q13);

	// Faster updates for signals with large predictors.
	let smooth_coef_q16 = smooth_coef_q16.max(pred2_q10.abs());

	// Smoothed mid and residual norms.
	let scale = scale >> 1;
	mid_res_amp_q0[0] = smlawb(
		mid_res_amp_q0[0],
		(sqrt_approx(nrgx) << scale) - mid_res_amp_q0[0],
		smooth_coef_q16,
	);
	// The residual energy is nrgy - 2 * pred * corr + pred^2 * nrgx.
	nrgy -= smulwb(corr, pred_q13) << (3 + 1);
	nrgy += smulwb(nrgx, pred2_q10) << 6;
	mid_res_amp_q0[1] = smlawb(
		mid_res_amp_q0[1],
		(sqrt_approx(nrgy) << scale) - mid_res_amp_q0[1],
		smooth_coef_q16,
	);

	let ratio_q14 = limit(div32_varq(mid_res_amp_q0[1], mid_res_amp_q0[0].max(1), 14), 0, 32767);
	(ratio_q14, pred_q13)
}

/// `silk_stereo_quant_pred`: quantize both predictors in place, writing their indices, then
/// subtract the second from the first as the decoder applies them.
fn quant_pred(pred_q13: &mut [i32; 2], ix: &mut [[i8; 3]; 2]) {
	let mut quant_pred_q13 = 0;
	for (pred, ix) in pred_q13.iter_mut().zip(ix.iter_mut()) {
		// Brute-force search, stopping once the error grows.
		let mut err_min_q13 = i32::MAX;
		'search: for i in 0..STEREO_PRED_QUANT_Q13.len() - 1 {
			let low_q13 = i32::from(STEREO_PRED_QUANT_Q13[i]);
			let step_q13 = smulwb(i32::from(STEREO_PRED_QUANT_Q13[i + 1]) - low_q13, HALF_SUB_STEP_Q16);
			for j in 0..QUANT_SUB_STEPS {
				let lvl_q13 = smlabb(low_q13, step_q13, 2 * j as i32 + 1);
				let err_q13 = (*pred - lvl_q13).abs();
				if err_q13 < err_min_q13 {
					err_min_q13 = err_q13;
					quant_pred_q13 = lvl_q13;
					ix[0] = i as i8;
					ix[1] = j as i8;
				} else {
					break 'search;
				}
			}
		}
		ix[2] = ix[0] / 3;
		ix[0] -= ix[2] * 3;
		*pred = quant_pred_q13;
	}
	pred_q13[0] -= pred_q13[1];
}

/// `silk_stereo_encode_pred`.
pub(super) fn encode_pred(range: &mut range::Encoder<'_>, ix: &[[i8; 3]; 2]) {
	let joint = 5 * ix[0][2] + ix[1][2];
	debug_assert!(joint < 25);
	range.icdf(joint as usize, &STEREO_PRED_JOINT_ICDF, 8);
	for row in ix {
		debug_assert!(row[0] < 3 && (row[1] as usize) < QUANT_SUB_STEPS);
		range.icdf(row[0] as usize, &UNIFORM3_ICDF, 8);
		range.icdf(row[1] as usize, &UNIFORM5_ICDF, 8);
	}
}

/// `silk_stereo_encode_mid_only`.
pub(super) fn encode_mid_only(range: &mut range::Encoder<'_>, mid_only: bool) {
	range.icdf(mid_only.into(), &STEREO_ONLY_CODE_MID_ICDF, 8);
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::safe::silk::fixed::rand;
	use crate::safe::silk::stereo::{decode_mid_only, decode_pred, ms_to_lr};
	use crate::safe::silk::{Rate, Stereo};

	/// Every level [`quant_pred`] can choose.
	fn levels() -> impl Iterator<Item = i32> {
		STEREO_PRED_QUANT_Q13.windows(2).flat_map(|pair| {
			let low_q13 = i32::from(pair[0]);
			let step_q13 = smulwb(i32::from(pair[1]) - low_q13, HALF_SUB_STEP_Q16);
			(0..QUANT_SUB_STEPS as i32).map(move |j| smlabb(low_q13, step_q13, 2 * j + 1))
		})
	}

	#[test]
	fn quantized_predictors_are_nearest_and_decode() {
		let mut buf = [0u8; 2048];
		let mut range = range::Encoder::new(&mut buf);
		let mut coded = Vec::new();
		let mut seed = 1;
		for k in 0..300 {
			// Sweep both predictors across their whole range, a little past it, and at random.
			seed = rand(seed);
			let original = [-17000 + 113 * k, 17000 - 97 * k, seed >> 17]
				.map(|p| p.clamp(-(1 << 14), 1 << 14))
				.into_iter()
				.cycle()
				.skip(k as usize % 3)
				.take(2)
				.collect::<Vec<_>>();
			let mut pred_q13 = [original[0], original[1]];
			let mut ix = [[0i8; 3]; 2];
			quant_pred(&mut pred_q13, &mut ix);
			let chosen = [pred_q13[0] + pred_q13[1], pred_q13[1]];
			for (original, chosen) in original.iter().zip(chosen) {
				let best = levels().map(|lvl| (original - lvl).abs()).min().unwrap();
				assert_eq!((original - chosen).abs(), best, "{original} quantized to {chosen}");
			}
			let mid_only = k % 5 == 0;
			encode_pred(&mut range, &ix);
			encode_mid_only(&mut range, mid_only);
			coded.push((pred_q13, mid_only));
		}
		let bytes = range.finish().unwrap();
		let mut range = range::Decoder::new(bytes);
		for (pred_q13, mid_only) in coded {
			assert_eq!(decode_pred(&mut range), pred_q13);
			assert_eq!(decode_mid_only(&mut range), mid_only);
		}
	}

	/// C's state after a switch to stereo.
	fn stereo_state() -> State {
		State {
			mid_side_amp_q0: [0, 1, 0, 1],
			smth_width_q14: 1 << 14,
			..State::default()
		}
	}

	/// Run `left` and `right` through [`State::lr_to_ms`] and the decoder's [`ms_to_lr`] in
	/// 20 ms frames at 16 kHz, returning the decoded left and right and the mid-only flags.
	fn round_trip(left: &[i16], right: &[i16], total_rate_bps: i32) -> (Vec<i16>, Vec<i16>, Vec<bool>) {
		const FS_KHZ: usize = 16;
		const LEN: usize = 20 * FS_KHZ;
		let mut encoder = stereo_state();
		let mut decoder = Stereo::default();
		let (mut out_left, mut out_right, mut mid_only) = (Vec::new(), Vec::new(), Vec::new());
		for (left, right) in left.as_chunks::<LEN>().0.iter().zip(right.as_chunks::<LEN>().0) {
			let mut x1 = [0i16; LEN + 2];
			let mut x2 = [0i16; LEN + 2];
			x1[2..].copy_from_slice(left);
			x2[2..].copy_from_slice(right);
			let mut rates = [0; 2];
			encoder.lr_to_ms(&mut x1, &mut x2, 1, &mut rates, total_rate_bps, 255, false, FS_KHZ, LEN);
			mid_only.push(encoder.mid_only_flags[1]);
			assert!(rates[0] > 0 && rates[1] >= 0 && rates[0] + rates[1] <= total_rate_bps);

			let mut buf = [0u8; 16];
			let mut range = range::Encoder::new(&mut buf);
			encode_pred(&mut range, &encoder.pred_ix[1]);
			let pred_q13 = decode_pred(&mut range::Decoder::new(range.finish().unwrap()));

			// The encoder codes `x1[1..=LEN]`, which the decoder places after two samples of history.
			let mut mid = [0i16; MAX_FRAME_LENGTH + 2];
			let mut side = [0i16; MAX_FRAME_LENGTH + 2];
			mid[2..LEN + 2].copy_from_slice(&x1[1..=LEN]);
			if !encoder.mid_only_flags[1] {
				side[2..LEN + 2].copy_from_slice(&x2[1..=LEN]);
			}
			ms_to_lr(&mut decoder, &mut mid, &mut side, &pred_q13, Rate::Khz16, LEN);
			out_left.extend_from_slice(&mid[1..=LEN]);
			out_right.extend_from_slice(&side[1..=LEN]);
		}
		(out_left, out_right, mid_only)
	}

	#[test]
	fn mid_side_reconstructs_left_right() {
		let mut seed = 7;
		let mut noise = || {
			seed = rand(seed);
			seed >> 21
		};
		let (left, right): (Vec<i16>, Vec<i16>) = (0..20 * 320)
			.map(|t| {
				let tone = 6000.0 * (t as f64 * 0.04).sin() + 3000.0 * (t as f64 * 0.31).sin();
				(
					(tone + f64::from(noise())) as i16,
					(0.6 * tone + f64::from(noise())) as i16,
				)
			})
			.unzip();
		let (out_left, out_right, mid_only) = round_trip(&left, &right, 40000);
		assert!(mid_only.iter().all(|&flag| !flag));
		// The decoder's output lags by two samples; the first frame ramps the width up from 0.
		// Rounding the prediction and the mid/side split each lose a little. The decoder
		// interpolates the predictors one sample later than the encoder, so where it jumps from
		// interpolated to final ones (8 ms into a frame), it is off by the interpolation's
		// accumulated rounding.
		for t in 320..left.len() {
			let tolerance = if t % 320 == 8 * 16 { 8 } else { 2 };
			for (out, input, channel) in [(&out_left, &left, "left"), (&out_right, &right, "right")] {
				let error = (i32::from(out[t]) - i32::from(input[t - 2])).abs();
				assert!(error <= tolerance, "{channel} off by {error} at {t}");
			}
		}
	}

	#[test]
	fn identical_channels_code_only_mid() {
		let signal: Vec<i16> = (0..10 * 320)
			.map(|t| (8000.0 * (t as f64 * 0.05).sin()) as i16)
			.collect();
		let (out_left, out_right, mid_only) = round_trip(&signal, &signal, 40000);
		assert!(mid_only.iter().all(|&flag| flag));
		assert_eq!(out_left[2..], signal[..signal.len() - 2]);
		assert_eq!(out_left, out_right);
	}
}
