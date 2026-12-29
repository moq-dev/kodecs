use super::*;

#[test]
fn bitrate_defaults_from_the_rate_and_clamps() {
	let mut encoder = Encoder::new(SampleRate::Hz48000, Channels::Stereo, Application::Voip).unwrap();
	// 60 per 2.5 ms frame, plus the rate per channel, until a frame is encoded.
	assert_eq!(encoder.bitrate(), 60 * 400 + 96_000);
	encoder.set_bitrate(NonZeroU32::new(32_000).unwrap()).unwrap();
	assert_eq!(encoder.bitrate(), 32_000);
	encoder.set_bitrate(NonZeroU32::new(1).unwrap()).unwrap();
	assert_eq!(encoder.bitrate(), 500);
	encoder.set_bitrate(NonZeroU32::new(i32::MAX as u32).unwrap()).unwrap();
	assert_eq!(encoder.bitrate(), 1_500_000);
	assert_eq!(encoder.lookahead(), 120 + 192);
}

#[test]
fn rejects_bad_arguments() {
	let mut encoder = Encoder::new(SampleRate::Hz48000, Channels::Stereo, Application::Audio).unwrap();
	let mut packet = [0u8; 4000];
	// Not a whole number of stereo frames.
	assert_eq!(encoder.encode_float(&[0.0; 3], &mut packet), Err(Error::BadArg));
	// Not an Opus frame duration.
	assert_eq!(encoder.encode_float(&[0.0; 100 * 2], &mut packet), Err(Error::BadArg));
	assert_eq!(encoder.encode_float(&[0.0; 5760 * 4], &mut packet), Err(Error::BadArg));
	// 120 ms is the longest frame Opus codes.
	assert!(encoder.encode_float(&[0.0; 5760 * 2], &mut packet).is_ok());
	assert_eq!(encoder.encode_float(&[0.0; 960 * 2], &mut []), Err(Error::BadArg));

	// A rejected bitrate keeps the last one.
	encoder.set_bitrate(NonZeroU32::new(64_000).unwrap()).unwrap();
	assert_eq!(
		encoder.set_bitrate(NonZeroU32::new(i32::MAX as u32 + 1).unwrap()),
		Err(Error::BadArg)
	);
	assert_eq!(encoder.bitrate(), 64_000);
}
