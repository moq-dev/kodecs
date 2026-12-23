use super::*;

#[test]
fn driver_strings_never_panic() {
	assert_eq!(c_string(b"vivid\0\0\0"), "vivid");
	assert_eq!(c_string(b"full"), "full");
	assert_eq!(c_string(b"stale\0junk"), "stale");
	assert_eq!(c_string(b"bad\xff\0"), "bad\u{fffd}");
}

#[test]
fn kernel_flags_survive_conversion() {
	// A newer kernel can return any bit, alone or alongside known flags.
	for raw in (0..32).flat_map(|bit| [1u32 << bit, !(1u32 << bit)]) {
		assert_eq!(u32::from(buffer::Flags::from(raw)), raw);
		assert_eq!(u32::from(capability::Flags::from(raw)), raw);
		assert_eq!(u32::from(format::description::Flags::from(raw)), raw);
		assert_eq!(u32::from(parameters::Capabilities::from(raw)), raw);
		assert_eq!(u32::from(parameters::Modes::from(raw)), raw);
	}
}
