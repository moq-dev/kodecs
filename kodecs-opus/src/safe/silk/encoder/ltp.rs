//! LTP gain quantization, from silk/quant_LTP_gains.c, VQ_WMat_EC.c, and
//! silk/float/wrappers_FLP.c's `silk_quant_LTP_gains_FLP`.
//! Copyright (c) 2006-2011 Skype Limited.

use super::super::fixed::{lin2log, log2lin, smlawb, smulbb};
use super::super::tables::{LTP_GAIN_VQ_0, LTP_GAIN_VQ_1, LTP_GAIN_VQ_2};
use super::super::{LTP_ORDER, MAX_NB_SUBFR};
use crate::safe::math::float2int;

/// `NB_LTP_CBKS`.
const NB_LTP_CBKS: usize = 3;
/// `SILK_FIX_CONST(MAX_SUM_LOG_GAIN_DB / 6.0, 7)`: 250 dB.
const MAX_SUM_LOG_GAIN_Q7: i32 = 5333;
/// `SILK_FIX_CONST(0.4, 7)`: a safety margin for pitch gain control, for factors such as
/// state rescaling and rewhitening.
const GAIN_SAFETY_Q7: i32 = 51;

/// `silk_LTP_vq_ptrs_Q7`: the codebooks, from lowest to highest rate.
const VQ_PTRS_Q7: [&[[i8; LTP_ORDER]]; NB_LTP_CBKS] = [&LTP_GAIN_VQ_0, &LTP_GAIN_VQ_1, &LTP_GAIN_VQ_2];

/// `silk_LTP_gain_BITS_Q5_ptrs`: the code length of each codebook vector.
const GAIN_BITS_Q5_PTRS: [&[u8]; NB_LTP_CBKS] = [
	&[15, 131, 138, 138, 155, 155, 173, 173],
	&[
		69, 93, 115, 118, 131, 138, 141, 138, 150, 150, 155, 150, 155, 160, 166, 160,
	],
	&[
		131, 128, 134, 141, 141, 141, 145, 145, 145, 150, 155, 155, 155, 155, 160, 160, 160, 160, 166, 166, 173, 173,
		182, 192, 182, 192, 192, 192, 205, 192, 205, 224,
	],
];

/// `silk_LTP_vq_gain_ptrs_Q7`: the maximum frequency response of each codebook vector's taps.
const VQ_GAIN_PTRS_Q7: [&[u8]; NB_LTP_CBKS] = [
	&[46, 2, 90, 87, 93, 91, 82, 98],
	&[109, 120, 118, 12, 113, 115, 117, 119, 99, 59, 87, 111, 63, 111, 112, 80],
	&[
		126, 124, 125, 124, 129, 121, 126, 23, 132, 127, 127, 127, 126, 127, 122, 133, 130, 134, 101, 118, 119, 145,
		126, 86, 124, 120, 123, 119, 170, 173, 107, 109,
	],
];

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
	let mut xx_q17 = [0i32; MAX_NB_SUBFR * LTP_ORDER * LTP_ORDER];
	for (q17, &value) in xx_q17.iter_mut().zip(xx).take(nb_subfr * LTP_ORDER * LTP_ORDER) {
		*q17 = float2int(value * 131072.0);
	}
	let mut x_x_q17 = [0i32; MAX_NB_SUBFR * LTP_ORDER];
	for (q17, &value) in x_x_q17.iter_mut().zip(x_x).take(nb_subfr * LTP_ORDER) {
		*q17 = float2int(value * 131072.0);
	}

	let mut quantized = Quantized::default();
	let mut b_q14 = [0i16; MAX_NB_SUBFR * LTP_ORDER];
	let pred_gain_db_q7 = quant_ltp_gains(
		&mut b_q14,
		&mut quantized.cbk_index,
		&mut quantized.periodicity_index,
		sum_log_gain_q7,
		&xx_q17,
		&x_x_q17,
		subfr_len,
		nb_subfr,
	);

	for (b, &q14) in b.iter_mut().zip(&b_q14).take(nb_subfr * LTP_ORDER) {
		*b = f32::from(q14) * (1.0 / 16384.0);
	}
	quantized.pred_gain_db = pred_gain_db_q7 as f32 * (1.0 / 128.0);
	quantized
}

/// `silk_quant_LTP_gains`: choose the codebook and each subframe's vector with the lowest
/// rate-distortion cost, returning the prediction gain in dB in Q7.
#[allow(clippy::too_many_arguments, reason = "mirrors the C function for review")]
fn quant_ltp_gains(
	b_q14: &mut [i16; MAX_NB_SUBFR * LTP_ORDER],
	cbk_index: &mut [i8; MAX_NB_SUBFR],
	periodicity_index: &mut usize,
	sum_log_gain_q7: &mut i32,
	xx_q17: &[i32; MAX_NB_SUBFR * LTP_ORDER * LTP_ORDER],
	x_x_q17: &[i32; MAX_NB_SUBFR * LTP_ORDER],
	subfr_len: usize,
	nb_subfr: usize,
) -> i32 {
	let mut temp_idx = [0i8; MAX_NB_SUBFR];
	let mut res_nrg_q15 = 0;
	let mut min_rate_dist_q7 = i32::MAX;
	let mut best_sum_log_gain_q7 = 0;
	// C leaves this uninitialized until a codebook vector qualifies, and it carries over
	// between subframes and codebooks.
	let mut gain_q7 = 0;
	for k in 0..NB_LTP_CBKS {
		let cl_q5 = GAIN_BITS_Q5_PTRS[k];
		let cbk_q7 = VQ_PTRS_Q7[k];
		let cbk_gain_q7 = VQ_GAIN_PTRS_Q7[k];

		res_nrg_q15 = 0;
		let mut rate_dist_q7 = 0;
		let mut sum_log_gain_tmp_q7 = *sum_log_gain_q7;
		for j in 0..nb_subfr {
			let max_gain_q7 = log2lin((MAX_SUM_LOG_GAIN_Q7 - sum_log_gain_tmp_q7) + (7 << 7)) - GAIN_SAFETY_Q7;
			let (index, res_nrg_q15_subfr, rate_dist_q7_subfr) = vq_wmat_ec(
				&mut gain_q7,
				xx_q17[j * LTP_ORDER * LTP_ORDER..][..LTP_ORDER * LTP_ORDER]
					.try_into()
					.expect("a 5x5 matrix"),
				x_x_q17[j * LTP_ORDER..][..LTP_ORDER].try_into().expect("a 5-vector"),
				cbk_q7,
				cbk_gain_q7,
				cl_q5,
				subfr_len,
				max_gain_q7,
			);
			temp_idx[j] = index;

			res_nrg_q15 = add_pos_sat32(res_nrg_q15, res_nrg_q15_subfr);
			rate_dist_q7 = add_pos_sat32(rate_dist_q7, rate_dist_q7_subfr);
			sum_log_gain_tmp_q7 = 0.max(sum_log_gain_tmp_q7 + lin2log(GAIN_SAFETY_Q7 + gain_q7) - (7 << 7));
		}

		if rate_dist_q7 <= min_rate_dist_q7 {
			min_rate_dist_q7 = rate_dist_q7;
			*periodicity_index = k;
			cbk_index[..nb_subfr].copy_from_slice(&temp_idx[..nb_subfr]);
			best_sum_log_gain_q7 = sum_log_gain_tmp_q7;
		}
	}

	let cbk_q7 = VQ_PTRS_Q7[*periodicity_index];
	for (b, &index) in b_q14
		.as_chunks_mut::<LTP_ORDER>()
		.0
		.iter_mut()
		.zip(&cbk_index[..nb_subfr])
	{
		let vector = &cbk_q7[usize::try_from(index).expect("codebook indices are nonnegative")];
		for (b, &value) in b.iter_mut().zip(vector) {
			*b = i16::from(value) << 7;
		}
	}

	// C reports the residual energy of the last codebook tried, not of the one chosen.
	if nb_subfr == 2 {
		res_nrg_q15 >>= 1;
	} else {
		res_nrg_q15 >>= 2;
	}

	*sum_log_gain_q7 = best_sum_log_gain_q7;
	smulbb(-3, lin2log(res_nrg_q15) - (15 << 7))
}

/// `silk_VQ_WMat_EC`: the entropy-constrained, matrix-weighted VQ of one subframe's 5 taps,
/// returning the best index, its residual energy in Q15, and its rate-distortion cost in Q8,
/// and writing its gain to `gain_q7`.
///
/// The products and sums wrap as C's do when its correlations are extreme.
#[allow(clippy::too_many_arguments, reason = "mirrors the C function for review")]
fn vq_wmat_ec(
	gain_q7: &mut i32,
	xx_q17: &[i32; LTP_ORDER * LTP_ORDER],
	x_x_q17: &[i32; LTP_ORDER],
	cb_q7: &[[i8; LTP_ORDER]],
	cb_gain_q7: &[u8],
	cl_q5: &[u8],
	subfr_len: usize,
	max_gain_q7: i32,
) -> (i8, i32, i32) {
	let mla = |a: i32, b: i32, c: i8| a.wrapping_add(b.wrapping_mul(c.into()));

	// Negate and convert to Q24.
	let neg_x_x_q24 = x_x_q17.map(|x| (x << 7).wrapping_neg());

	let mut rate_dist_q8 = i32::MAX;
	let mut res_nrg_q15 = i32::MAX;
	// If things go really bad, the index is at least safe.
	let mut ind = 0;
	for (k, ((cb_row_q7, &gain_tmp_q7), &cl)) in cb_q7.iter().zip(cb_gain_q7).zip(cl_q5).enumerate() {
		let gain_tmp_q7 = i32::from(gain_tmp_q7);
		// The quantization error 1 - 2 * xX * cb + cb' * XX * cb, plus SILK_FIX_CONST(0.001, 15).
		let mut sum1_q15: i32 = 32801;

		// A penalty for too large a gain.
		let penalty = 0.max(gain_tmp_q7 - max_gain_q7) << 11;

		// Each row of the symmetric XX, its upper triangle doubled.
		for row in 0..LTP_ORDER {
			let mut sum2_q24 = neg_x_x_q24[row];
			for col in row + 1..LTP_ORDER {
				sum2_q24 = mla(sum2_q24, xx_q17[row * LTP_ORDER + col], cb_row_q7[col]);
			}
			sum2_q24 <<= 1;
			sum2_q24 = mla(sum2_q24, xx_q17[row * (LTP_ORDER + 1)], cb_row_q7[row]);
			sum1_q15 = smlawb(sum1_q15, sum2_q24, cb_row_q7[row].into());
		}

		if sum1_q15 >= 0 {
			// Translate residual energy to bits using the high-rate assumption (6 dB is 1 bit
			// per sample).
			let bits_res_q8 = smulbb(subfr_len as i32, lin2log(sum1_q15.wrapping_add(penalty)) - (15 << 7));
			// Halving the code length component seems to slightly improve quality.
			let bits_tot_q8 = bits_res_q8 + (i32::from(cl) << (3 - 1));
			if bits_tot_q8 <= rate_dist_q8 {
				rate_dist_q8 = bits_tot_q8;
				res_nrg_q15 = sum1_q15.wrapping_add(penalty);
				ind = k as i8;
				*gain_q7 = gain_tmp_q7;
			}
		}
	}
	(ind, res_nrg_q15, rate_dist_q8)
}

/// `silk_ADD_POS_SAT32`: `a + b`, saturating when the sum's sign bit is set, as it is for any
/// negative sum.
fn add_pos_sat32(a: i32, b: i32) -> i32 {
	let sum = (a as u32).wrapping_add(b as u32);
	if sum & 0x8000_0000 != 0 {
		i32::MAX
	} else {
		sum as i32
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A deterministic pseudorandom sequence, so failures reproduce.
	fn lcg(seed: &mut u32) -> u32 {
		*seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
		*seed >> 8
	}

	/// A uniform value in [-1, 1).
	fn uniform(seed: &mut u32) -> f32 {
		(lcg(seed) % 65536) as f32 / 32768.0 - 1.0
	}

	/// Correlations that make each subframe's `targets` vector predict the signal exactly,
	/// leaving a residual energy of 0.001: `XX = s * I` and `xX = XX * target`.
	fn predictable(targets: &[[i8; LTP_ORDER]]) -> ([f32; 100], [f32; 20]) {
		let mut xx = [0f32; 100];
		let mut x_x = [0f32; 20];
		for (j, target) in targets.iter().enumerate() {
			let energy: f32 = target.iter().map(|&t| f32::from(t) * f32::from(t)).sum();
			let scale = 16384.0 / energy;
			for i in 0..LTP_ORDER {
				xx[j * 25 + i * 6] = scale;
				x_x[j * 5 + i] = scale * f32::from(target[i]) / 128.0;
			}
		}
		(xx, x_x)
	}

	#[test]
	fn coefficients_are_the_chosen_codebook_vectors() {
		let mut seed = 11;
		for nb_subfr in [2, MAX_NB_SUBFR] {
			for subfr_len in [40, 60, 80] {
				for _ in 0..500 {
					// A random positive semidefinite XX = A' A and xX, as normalized correlations.
					let mut xx = [0f32; 100];
					let mut x_x = [0f32; 20];
					for j in 0..nb_subfr {
						let a: [f32; 25] = std::array::from_fn(|_| uniform(&mut seed));
						for r in 0..LTP_ORDER {
							for c in 0..LTP_ORDER {
								xx[j * 25 + r * 5 + c] = (0..LTP_ORDER).map(|i| a[i * 5 + r] * a[i * 5 + c]).sum();
							}
							x_x[j * 5 + r] = uniform(&mut seed);
						}
					}
					let mut b = [f32::NAN; 20];
					let mut sum_log_gain_q7 = (lcg(&mut seed) % 6000) as i32;
					let quantized = quantize(&mut b, &mut sum_log_gain_q7, &xx, &x_x, subfr_len, nb_subfr);

					assert!(quantized.periodicity_index < NB_LTP_CBKS);
					assert!(sum_log_gain_q7 >= 0);
					let codebook = VQ_PTRS_Q7[quantized.periodicity_index];
					for (j, &index) in quantized.cbk_index[..nb_subfr].iter().enumerate() {
						let vector = codebook[index as usize];
						for (k, &value) in vector.iter().enumerate() {
							assert_eq!(b[j * 5 + k], f32::from(value) / 128.0);
						}
					}
					assert!(
						b[nb_subfr * 5..].iter().all(|b| b.is_nan()),
						"past the subframes untouched"
					);
				}
			}
		}
	}

	#[test]
	fn exactly_predictable_subframes_choose_their_vectors() {
		let targets = [LTP_GAIN_VQ_2[3], LTP_GAIN_VQ_2[17], LTP_GAIN_VQ_2[0], LTP_GAIN_VQ_2[31]];
		let (xx, x_x) = predictable(&targets);
		let mut b = [0f32; 20];
		let mut sum_log_gain_q7 = 0;
		let quantized = quantize(&mut b, &mut sum_log_gain_q7, &xx, &x_x, 80, MAX_NB_SUBFR);
		assert_eq!(quantized.periodicity_index, 2);
		assert_eq!(quantized.cbk_index, [3, 17, 0, 31]);
		// The residual is 0.001 of the signal, 30 dB down.
		assert!(
			(quantized.pred_gain_db - 30.0).abs() < 1.0,
			"{} dB",
			quantized.pred_gain_db
		);
	}

	#[test]
	fn exhausted_gain_budget_forces_low_gain_vectors() {
		let targets = [LTP_GAIN_VQ_2[3]; 4];
		let (xx, x_x) = predictable(&targets);
		let mut b = [0f32; 20];
		// Past MAX_SUM_LOG_GAIN_DB, every vector's gain is penalized.
		let mut sum_log_gain_q7 = 8000;
		let quantized = quantize(&mut b, &mut sum_log_gain_q7, &xx, &x_x, 80, MAX_NB_SUBFR);
		let gains = VQ_GAIN_PTRS_Q7[quantized.periodicity_index];
		for &index in &quantized.cbk_index {
			assert!(gains[index as usize] <= 23, "gain {} chosen", gains[index as usize]);
		}
	}

	#[test]
	fn negative_sums_saturate() {
		assert_eq!(add_pos_sat32(5, 7), 12);
		assert_eq!(add_pos_sat32(i32::MAX, 1), i32::MAX);
		assert_eq!(add_pos_sat32(0, -1), i32::MAX);
		assert_eq!(add_pos_sat32(10, -3), 7);
	}
}
