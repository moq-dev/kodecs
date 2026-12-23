//! Every Intra 4x4 prediction of a block at once (8.3.1.2), for the encoder to compare.
//!
//! Each directional mode's samples are neighbours, or 2 or 3-tap averages of adjacent ones, along
//! the edge from the bottom of the left column, through the corner, to the end of the top row. So
//! one pass computes those averages, and every row of every mode is a run of them.

use super::kernels::Strip;
use crate::decode::intra::Edges;
use crate::decode::mc::{PAD, Plane};

/// The corner's place in the edge, which the left column runs down from and the top row up from,
/// each repeating its last sample once more.
const CORNER: usize = 5;

/// A 4x4 block's predictions by every mode, four modes to a strip.
pub struct Predictions {
	strips: [Strip; 3],
	/// Which modes the block's neighbours allow, a bit each.
	pub allowed: u16,
}

impl Predictions {
	/// The predictions of the 4x4 luma block at (`x`, `y`) of `plane` from its unfiltered
	/// neighbours, of which `edges` says are there.
	pub fn new(plane: &Plane, x: usize, y: usize, edges: Edges) -> Self {
		let stride = plane.stride;
		// The corner, which the padding holds even at the picture's own.
		let corner = (y + PAD - 1) * stride + x + PAD - 1;
		let above: &[u8; 9] = plane.data[corner..][..9].try_into().expect("nine samples");
		let mut edge = [0u8; 16];
		edge[CORNER..CORNER + 9].copy_from_slice(above);
		for j in 0..4 {
			edge[CORNER - 1 - j] = plane.data[corner + (j + 1) * stride];
		}
		if !edges.top_right {
			let last = edge[CORNER + 4];
			edge[CORNER + 5..CORNER + 9].fill(last);
		}
		edge[0] = edge[1];
		edge[CORNER + 9] = edge[CORNER + 8];

		// `two[i]` averages edge samples `i` and `i + 1`, and `three[i]` is centred on `i`.
		let (mut two, mut three) = ([0u8; 16], [0u8; 16]);
		for i in 0..14 {
			let [a, b, c] = [edge[i], edge[i + 1], edge[i + 2]].map(u16::from);
			two[i] = ((a + b + 1) >> 1) as u8;
			three[i + 1] = ((a + 2 * b + c + 2) >> 2) as u8;
		}
		// Each row of horizontal-down starts two samples further down the left edge than the last,
		// and each of horizontal-up, which runs out of them and repeats the last.
		let hd = [
			two[1], three[2], two[2], three[3], two[3], three[4], two[4], three[5], three[6], three[7],
		];
		let last = edge[0];
		let hu = [
			two[3], three[3], two[2], three[2], two[1], three[1], last, last, last, last,
		];

		let mut strips = [[[0u8; 16]; 4]; 3];
		let mut set = |mode: usize, y: usize, row: [u8; 4]| {
			strips[mode / 4][y].as_chunks_mut().0[mode % 4] = row;
		};
		let run = |samples: &[u8], at: usize| -> [u8; 4] { samples[at..at + 4].try_into().expect("four samples") };
		for y in 0..4 {
			set(0, y, run(&edge, CORNER + 1));
			set(1, y, [edge[CORNER - 1 - y]; 4]);
			set(3, y, run(&three, CORNER + 2 + y));
			set(4, y, run(&three, CORNER - y));
			set(6, y, run(&hd, 6 - 2 * y));
			set(
				7,
				y,
				run(if y % 2 == 0 { &two } else { &three }, CORNER + 1 + y.div_ceil(2)),
			);
			set(8, y, run(&hu, 2 * y));
		}
		// Vertical-right shifts its first two rows a sample right, past the left edge's.
		set(5, 0, run(&two, CORNER));
		set(5, 1, run(&three, CORNER));
		set(5, 2, [three[4], two[5], two[6], two[7]]);
		set(5, 3, [three[3], three[5], three[6], three[7]]);

		let sum = |samples: &[u8]| samples.iter().map(|&s| u32::from(s)).sum::<u32>();
		let (left, top) = (sum(&edge[1..CORNER]), sum(&edge[CORNER + 1..CORNER + 5]));
		let dc = match (edges.top, edges.left) {
			(true, true) => (top + left + 4) >> 3,
			(true, false) => (top + 2) >> 2,
			(false, true) => (left + 2) >> 2,
			(false, false) => 128,
		};
		for y in 0..4 {
			set(2, y, [dc as u8; 4]);
		}

		let mut allowed = 1 << 2;
		if edges.top {
			allowed |= 1 << 0 | 1 << 3 | 1 << 7;
		}
		if edges.left {
			allowed |= 1 << 1 | 1 << 8;
		}
		if edges.top && edges.left && edges.top_left {
			allowed |= 1 << 4 | 1 << 5 | 1 << 6;
		}
		Self { strips, allowed }
	}

	/// The strips, mode `m` in block `m % 4` of strip `m / 4`.
	pub fn strips(&self) -> &[Strip; 3] {
		&self.strips
	}

	/// Row `y` of mode `mode`'s prediction.
	pub fn row(&self, mode: usize, y: usize) -> &[u8; 4] {
		&self.strips[mode / 4][y].as_chunks().0[mode % 4]
	}
}

#[cfg(test)]
mod test;
