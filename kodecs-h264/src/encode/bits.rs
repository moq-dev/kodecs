//! What a macroblock's prediction syntax takes in the slice's entropy coding, for the analysis to weigh.
#![forbid(unsafe_code)]

use super::cabac::States;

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
	/// How much more `mb_type` takes for an intra macroblock than for an inter one, in a P picture.
	pub intra: u32,
	/// `intra_chroma_pred_mode`.
	pub chroma_modes: [u32; 4],
}

impl Bits {
	/// CAVLC's codes.
	pub fn cavlc() -> Self {
		Self {
			mvd: None,
			// Left out, as the rest of the analysis was measured without it.
			intra: 0,
			chroma_modes: [0, 1, 2, 3].map(|mode| SCALE * ue(mode)),
		}
	}

	/// CABAC's, from the contexts in `states`, a slice's first, of a P slice if `p`.
	///
	/// The states the last picture ended in cost more: on kodecs-h264-reference's sources they lost 0.1%
	/// of BD-rate with P pictures and 2.5% intra. CAVLC's lengths of the partitions' and Intra 4x4 modes'
	/// syntax do as well as counting their bins.
	pub fn cabac(p: bool, states: &States) -> Self {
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
		Self {
			mvd: Some(mvd),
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
