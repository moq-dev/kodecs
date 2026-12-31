use super::*;
use crate::{Decoder, Gain, Mapping};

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

/// Integer input rejects exactly the lengths float input does, and leaves the encoder alone.
#[test]
#[cfg_attr(miri, ignore = "encodes every frame duration")]
fn input_types_take_the_same_lengths() {
	let mut packet = [0; 1276];
	for channels in [Channels::Mono, Channels::Stereo] {
		let mut encoder = Encoder::new(SampleRate::Hz8000, channels, Application::Voip).unwrap();
		let mut accepted = 0;
		for len in 0..2 * 2 * 960 + 2 {
			let range = encoder.final_range();
			let integers = encoder.encode(&vec![0; len], &mut packet);
			if integers.is_err() {
				assert_eq!(encoder.final_range(), range, "{len}");
			}
			let floats = encoder.encode_float(&vec![0.0; len], &mut packet);
			assert_eq!(integers.err(), floats.err(), "{len}");
			assert!(matches!(floats, Ok(_) | Err(Error::BadArg)), "{len}");
			accepted += usize::from(floats.is_ok());
		}
		assert_eq!(accepted, DURATIONS.len());
	}
}

/// Encodes one packet and decodes it, small enough for Miri.
fn round_trips(rate: SampleRate, application: Application, bitrate: u32, samples: usize) {
	let mut encoder = Encoder::new(rate, Channels::Mono, application).unwrap();
	encoder.set_bitrate(NonZeroU32::new(bitrate).unwrap()).unwrap();
	encoder.set_signal(Signal::Auto);
	encoder.set_dtx(true);
	encoder.set_inband_fec(InbandFec::On);
	encoder.set_packet_loss_perc(10).unwrap();
	let pcm: Vec<_> = (0..samples)
		.map(|i| if i / 20 % 2 == 0 { 0.25 } else { -0.25 })
		.collect();
	let mut packet = [0; 400];
	let len = encoder.encode_float(&pcm, &mut packet).unwrap();
	assert!(!encoder.in_dtx());
	// Redundancy describes an earlier packet, and this is the first.
	assert_eq!(crate::packet::has_lbrr(&packet[..len]), Ok(false));
	let mut decoder = Decoder::new(rate, &Mapping::new(1, 0, vec![0]).unwrap()).unwrap();
	decoder.set_gain(Gain::from_db(1.0).unwrap());
	let mut out = vec![0.0; samples];
	assert_eq!(decoder.decode_float(&packet[..len], &mut out), Ok(samples));
	assert_eq!(decoder.final_range(), encoder.final_range());
	assert!(out.iter().any(|&x| x != 0.0));
	encoder.reset();
	decoder.reset();
	// Below full scale, 16-bit output only rounds.
	let mut rounded = vec![0; samples];
	assert_eq!(decoder.decode(&packet[..len], &mut rounded), Ok(samples));
	let expected: Vec<_> = out.iter().map(|x| (x * 32768.0).round_ties_even() as i16).collect();
	assert_eq!(rounded, expected);
}

#[test]
fn one_silk_packet_round_trips() {
	round_trips(SampleRate::Hz8000, Application::Voip, 12_000, 80);
}

#[test]
fn one_celt_packet_round_trips() {
	round_trips(SampleRate::Hz48000, Application::Audio, 64_000, 120);
}
