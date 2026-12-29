//! Which vectors the generated runtime picks, so that tests run every path this CPU has.

use std::sync::{Mutex, PoisonError};

use crate::simd::choice::allow_avx2;

/// The vectors [`Kernels::Simd`](super::Kernels::Simd) runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vectors {
	/// SSE2 alone, forced on an x86-64 CPU that has AVX2.
	Sse2,
	/// The widest this CPU runs, as a decoder picks them.
	Widest,
}

/// Runs `check` with these vectors, or returns `false` without where this CPU gives no choice.
///
/// The choice is the whole process's, so callers take turns, and must not nest. A thread outside
/// `check` may run either path meanwhile, which compute the same samples.
pub fn with_vectors(vectors: Vectors, check: impl FnOnce()) -> bool {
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
	if vectors == Vectors::Sse2 {
		if !allow_avx2(true) {
			return false;
		}
		assert!(!allow_avx2(false), "the runtime still runs AVX2");
	}
	check();
	true
}

/// Runs `check` with each of this CPU's vectors in turn, as [`with_vectors`] does.
#[cfg(any(test, fuzzing))]
pub fn each_vectors(mut check: impl FnMut(Vectors)) {
	for vectors in [Vectors::Sse2, Vectors::Widest] {
		with_vectors(vectors, || check(vectors));
	}
}
