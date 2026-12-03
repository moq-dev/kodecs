//! Decoding band energies, from libopus's celt/quant_bands.c and celt/laplace.c.
//! Copyright (c) 2007-2008 CSIRO, 2007-2009 Xiph.Org Foundation, and 2007-2009 Jean-Marc
//! Valin.

use super::math;
use super::BANDS;
use crate::safe::range;

/// The most fine energy bits a band takes.
pub(super) const MAX_FINE_BITS: i32 = 8;

/// Mean energy in each band, quantized in Q4 and converted back to float.
pub(super) const E_MEANS: [f32; 25] = [
	6.437_5, 6.25, 5.75, 5.312_5, 5.062_5, 4.812_5, 4.5, 4.375, 4.875, 4.687_5, 4.562_5, 4.437_5, 4.875, 4.625,
	4.312_5, 4.5, 4.375, 4.625, 4.75, 4.437_5, 3.75, 3.75, 3.75, 3.75, 3.75,
];

/// Inter-frame prediction coefficients per frame size: 0.9, 0.8, 0.65, and 0.5.
const PRED_COEF: [f32; 4] = [
	29440.0 / 32768.0,
	26112.0 / 32768.0,
	21248.0 / 32768.0,
	16384.0 / 32768.0,
];
const BETA_COEF: [f32; 4] = [
	30147.0 / 32768.0,
	22282.0 / 32768.0,
	12124.0 / 32768.0,
	6554.0 / 32768.0,
];
const BETA_INTRA: f32 = 4915.0 / 32768.0;

/// Laplace model parameters for the coarse energy: per frame size, inter then intra, the
/// probability of zero and the decay rate of each band, both in Q8.
const E_PROB_MODEL: [[[u8; 42]; 2]; 4] = [
	[
		[
			72, 127, 65, 129, 66, 128, 65, 128, 64, 128, 62, 128, 64, 128, 64, 128, 92, 78, 92, 79, 92, 78, 90, 79,
			116, 41, 115, 40, 114, 40, 132, 26, 132, 26, 145, 17, 161, 12, 176, 10, 177, 11,
		],
		[
			24, 179, 48, 138, 54, 135, 54, 132, 53, 134, 56, 133, 55, 132, 55, 132, 61, 114, 70, 96, 74, 88, 75, 88,
			87, 74, 89, 66, 91, 67, 100, 59, 108, 50, 120, 40, 122, 37, 97, 43, 78, 50,
		],
	],
	[
		[
			83, 78, 84, 81, 88, 75, 86, 74, 87, 71, 90, 73, 93, 74, 93, 74, 109, 40, 114, 36, 117, 34, 117, 34, 143,
			17, 145, 18, 146, 19, 162, 12, 165, 10, 178, 7, 189, 6, 190, 8, 177, 9,
		],
		[
			23, 178, 54, 115, 63, 102, 66, 98, 69, 99, 74, 89, 71, 91, 73, 91, 78, 89, 86, 80, 92, 66, 93, 64, 102, 59,
			103, 60, 104, 60, 117, 52, 123, 44, 138, 35, 133, 31, 97, 38, 77, 45,
		],
	],
	[
		[
			61, 90, 93, 60, 105, 42, 107, 41, 110, 45, 116, 38, 113, 38, 112, 38, 124, 26, 132, 27, 136, 19, 140, 20,
			155, 14, 159, 16, 158, 18, 170, 13, 177, 10, 187, 8, 192, 6, 175, 9, 159, 10,
		],
		[
			21, 178, 59, 110, 71, 86, 75, 85, 84, 83, 91, 66, 88, 73, 87, 72, 92, 75, 98, 72, 105, 58, 107, 54, 115,
			52, 114, 55, 112, 56, 129, 51, 132, 40, 150, 33, 140, 29, 98, 35, 77, 42,
		],
	],
	[
		[
			42, 121, 96, 66, 108, 43, 111, 40, 117, 44, 123, 32, 120, 36, 119, 33, 127, 33, 134, 34, 139, 21, 147, 23,
			152, 20, 158, 25, 154, 26, 166, 21, 173, 16, 184, 13, 184, 10, 150, 13, 139, 15,
		],
		[
			22, 178, 63, 114, 74, 82, 84, 83, 92, 82, 103, 62, 96, 72, 96, 67, 101, 73, 107, 72, 113, 55, 118, 52, 125,
			52, 118, 52, 117, 55, 135, 49, 137, 39, 157, 32, 145, 29, 97, 33, 77, 40,
		],
	],
];

const SMALL_ENERGY_ICDF: [u8; 3] = [2, 1, 0];

/// The smallest probability of any Laplace symbol, and the symbols guaranteed it.
const LAPLACE_MINP: u32 = 1;
const LAPLACE_NMIN: u32 = 16;

/// Decode a value with a Laplace-like distribution: `fs` is the probability of zero and
/// `decay` the geometric decay, both in Q15.
fn laplace_decode(dec: &mut range::Decoder, mut fs: u32, decay: u32) -> i32 {
	let mut val = 0;
	let symbol = dec.decode_bin(15);
	let fm = symbol.index();
	let mut fl = 0;
	if fm >= fs {
		val += 1;
		fl = fs;
		let ft = 32768 - LAPLACE_MINP * (2 * LAPLACE_NMIN) - fs;
		fs = ((ft * (16384 - decay)) >> 15) + LAPLACE_MINP;
		// Search the decaying part of the distribution.
		while fs > LAPLACE_MINP && fm >= fl + 2 * fs {
			fs *= 2;
			fl += fs;
			fs = ((fs - 2 * LAPLACE_MINP) * decay) >> 15;
			fs += LAPLACE_MINP;
			val += 1;
		}
		// Everything beyond has probability LAPLACE_MINP.
		if fs <= LAPLACE_MINP {
			let di = (fm - fl) >> 1;
			val += di as i32;
			fl += 2 * di * LAPLACE_MINP;
		}
		if fm < fl + fs {
			val = -val;
		} else {
			fl += fs;
		}
	}
	symbol.update(fl..(fl + fs).min(32768));
	val
}

/// Decode the coarse energy of bands `start..end` into `old`, predicted from the previous
/// frame unless `intra`.
pub(super) fn unquant_coarse(
	start: usize,
	end: usize,
	old: &mut [f32; 2 * BANDS],
	intra: bool,
	dec: &mut range::Decoder,
	channels: usize,
	lm: usize,
) {
	let prob_model = &E_PROB_MODEL[lm][usize::from(intra)];
	let (coef, beta) = if intra {
		(0.0, BETA_INTRA)
	} else {
		(PRED_COEF[lm], BETA_COEF[lm])
	};
	let mut prev = [0.0f32; 2];
	let budget = dec.len() as i32 * 8;
	for i in start..end {
		for (c, prev) in prev.iter_mut().enumerate().take(channels) {
			let tell = dec.tell() as i32;
			let qi = if budget - tell >= 15 {
				let pi = 2 * i.min(20);
				laplace_decode(dec, u32::from(prob_model[pi]) << 7, u32::from(prob_model[pi + 1]) << 6)
			} else if budget - tell >= 2 {
				let qi = dec.icdf(&SMALL_ENERGY_ICDF, 2) as i32;
				(qi >> 1) ^ -(qi & 1)
			} else if budget - tell >= 1 {
				-i32::from(dec.bit_logp(1))
			} else {
				-1
			};
			let q = qi as f32;
			let band = &mut old[i + c * BANDS];
			*band = math::max(-9.0, *band);
			*band = coef * *band + *prev + q;
			*prev = *prev + q - beta * q;
		}
	}
}

/// Decode the fine energy bits `fine_quant` allocates to each band.
pub(super) fn unquant_fine(
	start: usize,
	end: usize,
	old: &mut [f32; 2 * BANDS],
	fine_quant: &[i32; BANDS],
	dec: &mut range::Decoder,
	channels: usize,
) {
	for i in start..end {
		let extra = fine_quant[i];
		if extra <= 0 {
			continue;
		}
		if dec.tell() as i32 + channels as i32 * extra > dec.len() as i32 * 8 {
			continue;
		}
		for c in 0..channels {
			let q2 = dec.bits(extra as u32);
			// libopus then scales by a previous quantizer step only its encoder has; here it is one.
			let offset = (q2 as f32 + 0.5) * (1 << (14 - extra)) as f32 * (1.0 / 16384.0) - 0.5;
			old[i + c * BANDS] += offset;
		}
	}
}

/// Spend the bits left after the spectrum on one more fine energy bit per band, by priority.
#[allow(
	clippy::too_many_arguments,
	reason = "mirrors libopus's unquant_energy_finalise, which the decoder calls once"
)]
pub(super) fn unquant_finalise(
	start: usize,
	end: usize,
	old: &mut [f32; 2 * BANDS],
	fine_quant: &[i32; BANDS],
	fine_priority: &[i32; BANDS],
	mut bits_left: i32,
	dec: &mut range::Decoder,
	channels: usize,
) {
	for prio in 0..2 {
		let mut i = start;
		while i < end && bits_left >= channels as i32 {
			if fine_quant[i] >= MAX_FINE_BITS || fine_priority[i] != prio {
				i += 1;
				continue;
			}
			for c in 0..channels {
				let q2 = dec.bits(1);
				let offset = (q2 as f32 - 0.5) * (1 << (14 - fine_quant[i] - 1)) as f32 * (1.0 / 16384.0);
				old[i + c * BANDS] += offset;
				bits_left -= 1;
			}
			i += 1;
		}
	}
}
