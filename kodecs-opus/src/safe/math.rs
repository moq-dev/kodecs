/// The signal scale between normalized PCM and the CELT float core.
pub(crate) const CELT_SIG_SCALE: f32 = 32_768.0;

/// Round a finite, representable codec value to the nearest integer, with ties to even.
pub(crate) fn float2int(value: f32) -> i32 {
	value.round_ties_even() as i32
}
