//! What a macroblock's prediction syntax takes in the slice's entropy coding, for the analysis to weigh.
#![forbid(unsafe_code)]

use super::cabac::{CONTEXTS, States, TRANSFORM_8X8};
use crate::decode::tables::{LAST_8X8, SIGNIFICANT_8X8, ZIGZAG_8X8};

/// What each count of [`Bits`] is of a bit: a CABAC bin takes a fraction of one.
pub const SCALE: u32 = 16;

/// `ue(v)`'s length for `value`.
pub fn ue(value: u32) -> u32 {
	2 * (32 - (value + 1).leading_zeros()) - 1
}

/// How many of an `mvd` component's sizes [`Bits`] lists: past the prefix of 9, a CABAC suffix grows as its
/// length does.
const SIZES: usize = 9;

/// The [`SCALE`]ths of a bit each choice takes.
#[derive(Debug)]
pub struct Bits {
	/// Each component's `mvd`, by its first bin's context and by size up to [`SIZES`], where CABAC codes it.
	mvd: Option<[[[u32; SIZES + 1]; 3]; 2]>,
	/// `ref_idx_l0` by reference and first-bin context increment (9.3.3.1.1.6).
	pub reference: [[u32; 4]; 16],
	/// How much more `mb_type` takes for an intra macroblock than for an inter one, in a P picture.
	pub intra: u32,
	/// `intra_chroma_pred_mode`.
	pub chroma_modes: [u32; 4],
	/// Each context's bins in 256ths of a bit, where CABAC codes them.
	pub residual: Option<Residual>,
}

/// A CABAC residual block's contexts (Tables 9-30 and 9-32): `significant_coeff_flag`'s, `last_significant_coeff_flag`'s,
/// and `coeff_abs_level_minus1`'s first.
struct Contexts {
	significant: usize,
	last: usize,
	level: usize,
}

impl Bits {
	/// CAVLC's codes.
	pub fn cavlc(refs: u8) -> Self {
		let mut reference = [[0; 4]; 16];
		if refs > 1 {
			for (index, costs) in reference[..usize::from(refs)].iter_mut().enumerate() {
				*costs = [if refs == 2 { SCALE } else { SCALE * ue(index as u32) }; 4];
			}
		}
		Self {
			mvd: None,
			reference,
			// Left out, as the rest of the analysis was measured without it.
			intra: 0,
			chroma_modes: [0, 1, 2, 3].map(|mode| SCALE * ue(mode)),
			residual: None,
		}
	}

	/// CABAC's, from the contexts in `states`, a slice's first, of a P slice if `p`.
	///
	/// The states the last picture ended in cost more: on kodecs-h264-reference's sources they lost 0.1%
	/// of BD-rate with P pictures and 2.5% intra. CAVLC's lengths of the partitions' and Intra 4x4 modes'
	/// syntax do as well as counting their bins.
	pub fn cabac(p: bool, high: bool, refs: u8, states: &States) -> Self {
		let bit = |i: usize, bin: bool| states.entropy(i, bin);
		let round = |bits: f64| (f64::from(SCALE) * bits).round() as u32;
		let mvd = [40, 47].map(|first| {
			std::array::from_fn(|inc| {
				std::array::from_fn(|size| {
					if size == 0 {
						return round(bit(first + inc, false));
					}
					let rest: f64 = (1..size).map(|n| bit(first + (n + 2).min(6), true)).sum();
					let end = if size < SIZES {
						bit(first + (size + 2).min(6), false)
					} else {
						0.0
					};
					// The sign is a bit.
					round(bit(first + inc, true) + rest + end + 1.0)
				})
			})
		});
		// Unlike CAVLC's te(v), CABAC codes unary including the terminating zero,
		// even for the last active reference. Only bin zero depends on neighbours.
		let mut reference = [[0; 4]; 16];
		if refs > 1 {
			let mut prefix = 0.0;
			for (index, costs) in reference[..usize::from(refs)].iter_mut().enumerate() {
				let next = if index == 1 { 58 } else { 59 };
				let suffix = if index == 0 { 0.0 } else { prefix + bit(next, false) };
				*costs = std::array::from_fn(|inc| round(bit(54 + inc, index > 0) + suffix));
				if index > 0 {
					prefix += bit(next, true);
				}
			}
		}
		Self {
			mvd: Some(mvd),
			reference,
			intra: if p {
				round((bit(14, true) - bit(14, false)).max(0.0))
			} else {
				0
			},
			chroma_modes: [
				bit(64, false),
				bit(64, true) + bit(67, false),
				bit(64, true) + bit(67, true) + bit(67, false),
				bit(64, true) + 2.0 * bit(67, true),
			]
			.map(round),
			residual: high.then(|| {
				Residual(std::array::from_fn(|i| {
					[false, true].map(|bin| (256.0 * bit(i, bin)).round() as u32)
				}))
			}),
		}
	}

	/// Component `i` of an `mvd` of `size` quarter samples, whose first bin's context is `inc`.
	pub fn mvd(&self, i: usize, inc: usize, size: u32) -> u32 {
		match &self.mvd {
			None => SCALE * ue(2 * size),
			Some(mvd) => {
				let bits = &mvd[i][inc];
				match size.checked_sub(SIZES as u32) {
					None => bits[size as usize],
					// The third-order Exp-Golomb suffix.
					Some(rest) => bits[SIZES] + SCALE * (ue(rest >> 3) + 3),
				}
			}
		}
	}
}

/// CABAC coefficients are priced only when choosing High's transform size.
#[derive(Debug)]
pub struct Residual([[u32; 2]; CONTEXTS]);

impl Residual {
	/// A 4x4 luma block's `levels` in scan order, in 256ths of a bit, from the contexts in the slice's first states.
	pub fn block4(&self, levels: &[i32; 16]) -> u32 {
		const CONTEXTS: Contexts = Contexts {
			significant: 134,
			last: 195,
			level: 247,
		};
		// Between a block whose neighbours are both coded and one whose aren't.
		let coded = |bin: usize| (self.0[93][bin] + self.0[96][bin]) / 2;
		let Some(last) = levels.iter().rposition(|&level| level != 0) else {
			return coded(0);
		};
		coded(1) + self.block(levels, last, &CONTEXTS, |i| (i, i))
	}

	/// The same of an 8x8 one's, in raster order.
	pub fn block8(&self, levels: &[[i32; 16]; 4]) -> u32 {
		const CONTEXTS: Contexts = Contexts {
			significant: TRANSFORM_8X8 + 3,
			last: TRANSFORM_8X8 + 18,
			level: TRANSFORM_8X8 + 27,
		};
		let raster = levels.as_flattened();
		let scan: [i32; 64] = std::array::from_fn(|i| raster[usize::from(ZIGZAG_8X8[i])]);
		let Some(last) = scan.iter().rposition(|&level| level != 0) else {
			return 0;
		};
		self.block(&scan, last, &CONTEXTS, |i| (SIGNIFICANT_8X8[i], LAST_8X8[i]))
	}

	/// The syntax of the levels up to the `last` other than 0.
	fn block(&self, levels: &[i32], last: usize, contexts: &Contexts, map: impl Fn(usize) -> (usize, usize)) -> u32 {
		let mut bits = 0;
		for (i, &level) in levels[..=last].iter().enumerate() {
			// The final position's flags are inferred.
			if i + 1 < levels.len() {
				let (significant, ended) = map(i);
				bits += self.0[contexts.significant + significant][usize::from(level != 0)];
				if level != 0 {
					bits += self.0[contexts.last + ended][usize::from(i == last)];
				}
			}
		}
		let (mut first, mut rest) = (1, 5);
		for &level in levels[..=last].iter().rev().filter(|&&level| level != 0) {
			let size = level.unsigned_abs();
			// The sign.
			bits += 256 + self.0[contexts.level + first][usize::from(size > 1)];
			if size > 1 {
				let [end, more] = self.0[contexts.level + rest];
				bits += more * (size.min(15) - 2);
				bits += if size < 15 { end } else { 256 * ue(size - 15) };
				first = 0;
				rest = (rest + 1).min(9);
			} else if first != 0 {
				first = (first + 1).min(4);
			}
		}
		bits
	}
}
