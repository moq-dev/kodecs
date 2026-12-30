//! Reference planes and the safe boundary to Rattle motion compensation (8.4.2.2).
#![forbid(unsafe_code)]

#[cfg(any(test, fuzzing))]
pub mod fuzz;
mod interpolate;
pub use interpolate::*;
#[cfg(test)]
mod tests;
#[cfg(any(test, fuzzing, feature = "internals"))]
mod vectors;
#[cfg(any(test, fuzzing, feature = "internals"))]
pub use vectors::*;

pub use crate::api::Plane;

/// Samples of padding around a [`Plane`], replicating its edges: blocks whose filter footprint
/// stays inside it read the plane directly, and the rest go through edge emulation.
pub const PAD: usize = 32;

impl Plane {
	pub fn new(width: usize, height: usize) -> Self {
		Self::allocate(width, height).expect("bounded coded dimensions")
	}

	pub fn extend(&mut self) {
		assert!(
			crate::api::extend_plane(&mut self.data, self.width, self.height, self.stride),
			"padded plane layout"
		);
	}
}
