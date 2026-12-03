//! Gain quantization, from silk/gain_quant.c's encoder half.
//! Copyright (c) 2006-2011 Skype Limited.

use super::super::fixed::{limit, lin2log, log2lin, smulwb};
use super::N_LEVELS_QGAIN;

const MIN_DELTA_GAIN_QUANT: i32 = -4;
const MAX_DELTA_GAIN_QUANT: i32 = 36;
/// `OFFSET`: `(MIN_QGAIN_DB * 128) / 6 + 16 * 128`, for a minimum of 2 dB.
const OFFSET: i32 = 2090;
/// `SCALE_Q16`, for 64 levels from 2 to 88 dB.
const SCALE_Q16: i32 = 2251;
/// `INV_SCALE_Q16`.
const INV_SCALE_Q16: i32 = 1_907_825;

/// `silk_gains_quant`: quantize each subframe's gain in `gain_q16` (in place, to the
/// dequantized gain) into `ind`, tracking the previous index `prev_ind`.
pub(super) fn quantize(ind: &mut [i8], gain_q16: &mut [i32], prev_ind: &mut i8, conditional: bool) {
	for (k, (ind, gain)) in ind.iter_mut().zip(gain_q16.iter_mut()).enumerate() {
		// Convert to log scale, scale, floor().
		*ind = smulwb(SCALE_Q16, lin2log(*gain) - OFFSET) as i8;

		// Round towards the previous quantized gain (hysteresis).
		if *ind < *prev_ind {
			*ind += 1;
		}
		*ind = limit((*ind).into(), 0, N_LEVELS_QGAIN - 1) as i8;

		let prev = i32::from(*prev_ind);
		if k == 0 && !conditional {
			// Full index.
			*ind = limit((*ind).into(), prev + MIN_DELTA_GAIN_QUANT, N_LEVELS_QGAIN - 1) as i8;
			*prev_ind = *ind;
		} else {
			// Delta index.
			let mut delta = i32::from(*ind) - prev;

			// Large increases take double steps, so the top level stays reachable.
			let threshold = 2 * MAX_DELTA_GAIN_QUANT - N_LEVELS_QGAIN + prev;
			if delta > threshold {
				delta = threshold + ((delta - threshold + 1) >> 1);
			}
			delta = limit(delta, MIN_DELTA_GAIN_QUANT, MAX_DELTA_GAIN_QUANT);

			// Accumulate deltas.
			*prev_ind = if delta > threshold {
				(prev + (delta << 1) - threshold).min(N_LEVELS_QGAIN - 1) as i8
			} else {
				(prev + delta) as i8
			};

			// Shift to make nonnegative.
			*ind = (delta - MIN_DELTA_GAIN_QUANT) as i8;
		}

		// Scale and convert to linear scale; 3967 is 31 in Q7.
		*gain = log2lin((smulwb(INV_SCALE_Q16, (*prev_ind).into()) + OFFSET).min(3967));
	}
}

/// `silk_gains_ID`: a unique identifier of a gain index vector.
pub(super) fn id(ind: &[i8]) -> i32 {
	ind.iter().fold(0, |id, &ind| i32::from(ind) + (id << 8))
}

#[cfg(test)]
mod tests {
	use super::super::super::channel::gains_dequant;
	use super::*;

	/// A deterministic pseudorandom sequence, so failures reproduce.
	fn lcg(seed: &mut u32) -> u32 {
		*seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
		*seed >> 8
	}

	#[test]
	fn dequantizing_the_indices_reproduces_the_quantized_gains() {
		let mut seed = 1;
		for nb_subfr in [2, 4] {
			for conditional in [false, true] {
				for _ in 0..2000 {
					let mut gains = [0i32; 4];
					for gain in &mut gains[..nb_subfr] {
						// Gains from below the minimum to above the maximum, log-uniform.
						*gain = 1 << (lcg(&mut seed) % 31);
						*gain += (lcg(&mut seed) as i32) & (*gain - 1);
					}
					let start = (lcg(&mut seed) % 64) as i8;
					let mut ind = [0i8; 4];
					let mut prev = start;
					quantize(&mut ind[..nb_subfr], &mut gains[..nb_subfr], &mut prev, conditional);

					let mut dequant = [0i32; 4];
					let mut dequant_prev = start;
					gains_dequant(
						&mut dequant[..nb_subfr],
						&ind[..nb_subfr],
						&mut dequant_prev,
						conditional,
					);
					assert_eq!(dequant, gains);
					assert_eq!(dequant_prev, prev);

					// Every index is in range of the entropy coder's tables.
					for (k, &ind) in ind[..nb_subfr].iter().enumerate() {
						let max = if k == 0 && !conditional {
							N_LEVELS_QGAIN
						} else {
							MAX_DELTA_GAIN_QUANT - MIN_DELTA_GAIN_QUANT + 1
						};
						assert!((0..max).contains(&i32::from(ind)), "index {ind} out of range");
					}
				}
			}
		}
	}

	#[test]
	fn quantized_gains_track_the_input_within_a_step() {
		// From a matching previous index, a steady gain quantizes to within one level (~1.4 dB).
		for db in 4..86 {
			let target = 10f64.powf(f64::from(db) / 20.0) * 65536.0;
			let mut gains = [target as i32; 4];
			let mut ind = [0i8; 4];
			let mut prev = 0;
			quantize(&mut ind, &mut gains, &mut prev, false);
			let mut prev2 = prev;
			let mut gains2 = [target as i32; 4];
			quantize(&mut ind, &mut gains2, &mut prev2, true);
			for &gain in &gains2 {
				let error_db = 20.0 * (f64::from(gain) / target).log10();
				assert!(error_db.abs() < 1.5, "{db} dB quantized {error_db:+.2} dB off");
			}
		}
	}

	#[test]
	fn ids_differ_by_any_index() {
		assert_eq!(id(&[1, 2, 3, 4]), 0x0102_0304);
		assert_eq!(id(&[63, 40]), (63 << 8) + 40);
		assert_ne!(id(&[5, 4, 4, 4]), id(&[4, 5, 4, 4]));
	}
}
