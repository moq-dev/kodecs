//! Boundary strengths (8.7.2.1), derived for a whole macroblock at once as masks of its 4x4 blocks.
#![forbid(unsafe_code)]

use crate::api;
use crate::decode::picture::Motion;
use crate::decode::state::Mbs;

/// A macroblock's list 0 or list 1 vectors, in raster order.
type Vectors = [[i16; 2]; 16];

/// Per-row flags and QPs, plus the picture-wide motion slices indexed from `start`.
pub struct Row<'a> {
	/// The index of each macroblock's slice.
	pub slice: &'a [u32],
	/// `QPY`.
	pub qp: &'a [i8],
	transform_8x8: &'a [bool],
	intra: &'a [bool],
	uniform: &'a [bool],
	coded: &'a [u16],
	start: usize,
	mv: &'a [[Vectors; 2]],
	refs: &'a [[[u64; 4]; 2]],
}

impl<'a> Row<'a> {
	/// Row `row` of a picture.
	#[inline(always)]
	pub fn new(motion: &'a Motion, mbs: &'a Mbs, row: usize) -> Self {
		let (start, width) = (row * mbs.width, mbs.width);
		Self {
			slice: &mbs.slice[start..][..width],
			qp: &mbs.qp[start..][..width],
			transform_8x8: &mbs.transform_8x8[start..][..width],
			intra: &motion.intra[start..][..width],
			uniform: &mbs.uniform[start..][..width],
			coded: &mbs.coded[start..][..width],
			start,
			mv: &motion.mv,
			refs: &motion.refs,
		}
	}
}

/// Weak bS 1, 2 and 3 masks and whole strong edges, vertical edges first.
#[derive(Clone, Copy)]
pub struct Strengths(pub [u32; 4]);

#[cfg(test)]
impl Strengths {
	pub fn edge(self, edge: usize) -> [u8; 4] {
		api::boundary(self.0, edge)
	}

	pub fn edges(self) -> u32 {
		let [one, two, three, strong] = self.0;
		let any = one | two | three;
		let any = any | any >> 1;
		(any | any >> 2) & 0x1111_1111 | strong
	}
}

/// Select the current macroblock and its two neighbours in the same picture.
/// In the first column the disabled left edge uses the current block as a stand-in.
pub fn strengths([above, current]: [&Row; 2], col: usize, outer: [bool; 2]) -> Strengths {
	let left = col.saturating_sub(1);
	let indices = [current.start + col, current.start + left, above.start + col];
	Strengths(
		api::strengths(
			current.transform_8x8[col],
			outer,
			[current.intra[col], current.intra[left], above.intra[col]],
			current.uniform[col] && current.uniform[left] && above.uniform[col],
			[current.coded[col], current.coded[left], above.coded[col]],
			current.mv,
			current.refs,
			indices,
		)
		.expect("motion for every reconstructed macroblock"),
	)
}

#[cfg(test)]
mod test;
