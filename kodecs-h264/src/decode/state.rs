//! Shared per-macroblock state for reconstruction and deblocking.
#![forbid(unsafe_code)]

pub use crate::api::{Mbs, SliceParams};

impl Default for Mbs {
	fn default() -> Self {
		Self::new()
	}
}
