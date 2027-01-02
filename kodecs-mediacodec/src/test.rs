use super::*;

/// Compiled for Android too, where the native handles are not `Send` by default.
#[test]
fn codecs_and_frames_move_between_threads() {
	fn send<T: Send>() {}
	send::<encode::Encoder>();
	send::<decode::Decoder>();
	send::<decode::HardwareFrame>();
}

#[cfg(not(target_os = "android"))]
#[test]
fn other_targets_refuse_to_open() {
	let n = |value| NonZeroU32::new(value).unwrap();
	let config = Config::new(Codec::H264, n(640), n(480), FrameRate::new(n(30), n(1)), n(1));
	assert!(matches!(encode::Encoder::new(config), Err(Error::Unsupported(_))));
	assert!(matches!(decode::Decoder::new(config), Err(Error::Unsupported(_))));
}

#[test]
fn translated_state_preserves_unwind_safety() {
	fn check<T: std::panic::RefUnwindSafe>() {}
	check::<encode::Encoder>();
	check::<decode::Decoder>();
	check::<decode::HardwareFrame>();
	check::<EncodedFrame>();
	check::<DecodedFrame>();
	check::<Config>();
	check::<Error>();
	// Also exercise the generated handles on non-Android hosts.
	check::<state::EncoderState>();
}
