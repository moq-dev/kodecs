use super::*;

fn n(value: u32) -> NonZeroU32 {
	NonZeroU32::new(value).unwrap()
}

#[test]
fn equal_frame_rates_compare_equal() {
	let rate = FrameRate::new(n(30_000), n(1_000));
	assert_eq!(rate, FrameRate::new(n(30), n(1)));
	assert_eq!(rate.as_f64(), 30.0);
	let ntsc = FrameRate::new(n(30_000), n(1_001));
	assert_eq!((ntsc.numerator().get(), ntsc.denominator().get()), (30_000, 1_001));
}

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
	let config = Config::new(Codec::H264, n(640), n(480), FrameRate::new(n(30), n(1)), n(1));
	assert!(matches!(encode::Encoder::new(config), Err(Error::Unsupported(_))));
	assert!(matches!(decode::Decoder::new(config), Err(Error::Unsupported(_))));
}
