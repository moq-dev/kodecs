//! The kernels of inter prediction, for tests to compare with their scalar twins.

pub use crate::api::{
	Area, Weight, average, chroma, chroma_direct, luma, luma_direct, scalar_blend, scalar_chroma, scalar_luma, weigh,
};

#[cfg(any(test, all(fuzzing, mir2rs_test_sets)))]
pub(crate) mod check;
#[cfg(test)]
mod test;

/// The vectors that the generated runtime picks.
#[cfg(any(test, all(mir2rs_test_sets, any(fuzzing, feature = "internals"))))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vectors {
	/// SSE2 alone, forced on an x86-64 CPU that has AVX2.
	Sse2,
	/// The widest this CPU runs, as a decoder picks them.
	Widest,
}

/// Runs `check` with each of this CPU's vectors in turn.
///
/// The choice is the whole process's, so callers take turns, and must not nest. A thread outside `check` may run either path
/// meanwhile, which compute the same samples.
#[cfg(any(test, all(mir2rs_test_sets, any(fuzzing, feature = "internals"))))]
pub fn each_vectors(mut check: impl FnMut(Vectors)) {
	use std::sync::{Mutex, PoisonError};

	use crate::simd::allow_avx2;

	/// Leaves the runtime to pick again, also when `check` panics.
	struct Restore;
	impl Drop for Restore {
		fn drop(&mut self) {
			allow_avx2(true);
		}
	}

	static TURN: Mutex<()> = Mutex::new(());
	let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
	// Dropped before the turn ends.
	let _restore = Restore;
	if allow_avx2(true) {
		assert!(!allow_avx2(false), "the runtime still runs AVX2");
		check(Vectors::Sse2);
		allow_avx2(true);
	}
	check(Vectors::Widest);
}
