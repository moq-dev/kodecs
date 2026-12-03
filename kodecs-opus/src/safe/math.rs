/// The signal scale between normalized PCM and the CELT float core.
pub(crate) const CELT_SIG_SCALE: f32 = 32_768.0;

/// Round a finite, representable codec value to the nearest integer, with ties to even.
#[allow(dead_code, reason = "shared with the safe encoder port")]
pub(crate) fn float2int(value: f32) -> i32 {
	value.round_ties_even() as i32
}

#[cfg(test)]
mod tests {
	use super::float2int;

	#[test]
	fn rounds_halfway_values_to_even_on_both_sides_of_zero() {
		assert_eq!([-2.5, -1.5, -0.5, 0.5, 1.5, 2.5].map(float2int), [-2, -2, 0, 0, 2, 2]);
	}
}
