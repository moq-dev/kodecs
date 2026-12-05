use super::*;

/// Verus checks the contract only at this crate's calls: a call it never saw panics instead.
#[test]
#[should_panic(expected = "outside the kernels' contract")]
fn filter_refuses_a_short_destination() {
	let src = vec![0u8; 64 * 64];
	let mut dst = [0u8; 16];
	filter(&Kernels::detect(), Filter::Hv, &mut dst, 16, &src, 0, 64, 16, 16);
}
