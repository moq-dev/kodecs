//! Shared per-macroblock state for reconstruction and deblocking.
#![forbid(unsafe_code)]

pub use crate::api::{Mbs, SliceParams};

impl Default for Mbs {
	fn default() -> Self {
		Self::new()
	}
}

impl Mbs {
	pub fn reset(&mut self, width: usize, height: usize) {
		assert!(self.reset_picture(width, height), "validated picture size");
	}
}
