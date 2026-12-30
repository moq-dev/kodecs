//! Shared per-macroblock state for reconstruction and deblocking.
#![forbid(unsafe_code)]

pub use crate::api::{MbNeighbour as Neighbour, Mbs, SliceParams};

impl Default for Mbs {
	fn default() -> Self {
		Self::new()
	}
}

impl Mbs {
	pub fn reset(&mut self, width: usize, height: usize) {
		assert!(self.reset_picture(width, height), "validated picture size");
	}

	pub fn neighbour_totals(&self, a: Option<usize>, b: Option<usize>) -> ([i8; 8], [i8; 8]) {
		crate::api::neighbour_totals(a.map(|i| self.neighbours[i]), b.map(|i| self.neighbours[i]))
	}
}
