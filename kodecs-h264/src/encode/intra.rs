//! Every Intra 4x4 prediction of a block at once (8.3.1.2), for the encoder to compare.

use super::kernels::Strip;
use crate::decode::intra::Edges;
use crate::decode::mc::{PAD, Plane};

/// A 4x4 block's predictions by every mode, four modes to a strip.
pub struct Predictions(crate::api::Predictions);

impl Predictions {
	/// The predictions of the 4x4 luma block at (`x`, `y`) of `plane` from its unfiltered
	/// neighbours, of which `edges` says are there.
	pub fn new(plane: &Plane, x: usize, y: usize, edges: Edges) -> Self {
		// The corner, which the padding holds even at the picture's own.
		let corner = (y + PAD - 1) * plane.stride + x + PAD - 1;
		let candidates = crate::api::candidates4x4(&plane.data[corner..], plane.stride, edges);
		Self(candidates.expect("the padding holds every neighbour"))
	}

	/// Whether the block's neighbours allow `mode`.
	pub fn allows(&self, mode: u8) -> bool {
		self.0.allowed >> mode & 1 != 0
	}

	/// The strips, mode `m` in block `m % 4` of strip `m / 4`.
	pub fn strips(&self) -> &[Strip; 3] {
		&self.0.strips
	}

	/// Row `y` of mode `mode`'s prediction.
	pub fn row(&self, mode: usize, y: usize) -> &[u8; 4] {
		&self.0.strips[mode / 4][y].as_chunks().0[mode % 4]
	}
}

#[cfg(test)]
mod test;
