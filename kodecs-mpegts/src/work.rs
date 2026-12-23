//! Counts the steps of the loops a peer's bytes drive, so the fuzz targets can hold them to a
//! line in the input. Without the `fuzz` feature it is nothing.

/// Count `steps` of an inner loop.
#[inline(always)]
pub(crate) fn work(steps: usize) {
	#[cfg(feature = "fuzz")]
	crate::fuzz::usage::work(steps);
	#[cfg(not(feature = "fuzz"))]
	let _ = steps;
}
