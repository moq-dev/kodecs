#![forbid(unsafe_code)]
use kodecs_aac::{
	ChannelLayout, ChannelLayoutError, Decoder, EncodeError, Encoder, SampleRate, SampleRateError, Signal, parse_config,
};

const FRAME: usize = Encoder::FRAME_LEN;

/// Something to code in each frame, and never the same.
fn frame(index: usize, channels: usize) -> Vec<f32> {
	(0..FRAME * channels)
		.map(|i| (((index * FRAME * channels + i) as f32 * 0.37).sin() * (i as f32 * 0.0113).cos()) * 0.4)
		.collect()
}

fn encode(encoder: &mut Encoder, samples: &[f32]) -> Vec<u8> {
	let mut unit = vec![0; encoder.max_packet_len()];
	let length = encoder.encode_interleaved(samples, &mut unit).unwrap();
	unit.truncate(length);
	unit
}

#[test]
fn settings_that_do_not_exist() {
	for rate in [0, 7350, 8001, 22000, 44000, 192_000, u32::MAX] {
		assert_eq!(SampleRate::try_from(rate), Err(SampleRateError(rate)));
	}
	// Seven channels are 6.1.
	for channels in [0, 7, 9, 257, usize::MAX] {
		assert_eq!(ChannelLayout::try_from(channels), Err(ChannelLayoutError(channels)));
	}
	for channels in [1, 2, 3, 4, 5, 6, 8] {
		let layout = ChannelLayout::try_from(channels).unwrap();
		assert_eq!(layout.channels(), channels);
		for rate in [
			8000, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000, 64000, 88200, 96000,
		] {
			let sample_rate = SampleRate::try_from(rate).unwrap();
			assert_eq!(sample_rate.hz(), rate);
			let (least, most) = Encoder::bitrates(sample_rate, layout).into_inner();
			assert!(Encoder::new(sample_rate, layout, most).is_ok());
			for bitrate in [0, least - 1, most + 1, u32::MAX] {
				assert_eq!(
					Encoder::new(sample_rate, layout, bitrate).err(),
					Some(EncodeError::Bitrate)
				);
			}
			let mut encoder = Encoder::new(sample_rate, layout, least).unwrap();
			assert_eq!(encoder.set_bitrate(most + 1), Err(EncodeError::Bitrate));
			assert_eq!(encoder.bitrate(), least);
			let full = channels - usize::from(channels >= 6);
			assert_eq!(encoder.max_packet_len(), 768 * full);
			assert_eq!(u64::from(most), 6144 * full as u64 * u64::from(rate) / 1024);
		}
	}
}

#[test]
fn the_config_says_what_the_stream_is() {
	for (rate, layout, config) in [
		(44100, ChannelLayout::Stereo, [0x12, 0x10]),
		(48000, ChannelLayout::Mono, [0x11, 0x88]),
		(16000, ChannelLayout::Mono, [0x14, 0x08]),
		(8000, ChannelLayout::Surround30, [0x15, 0x98]),
		(96000, ChannelLayout::Surround51, [0x10, 0x30]),
		(48000, ChannelLayout::Surround71, [0x11, 0xe0]),
	] {
		let sample_rate = SampleRate::try_from(rate).unwrap();
		let (least, _) = Encoder::bitrates(sample_rate, layout).into_inner();
		let encoder = Encoder::new(sample_rate, layout, least).unwrap();
		assert_eq!(encoder.config(), [config[0], config[1], 0x56, 0xe5, 0]);
		let parsed = parse_config(&encoder.config()).unwrap();
		assert_eq!((parsed.rate, parsed.core_rate), (rate, rate));
		assert_eq!(usize::from(parsed.channels), layout.channels());
		assert_eq!((parsed.sbr, parsed.ps), (Signal::Absent, Signal::Absent));
	}
}

#[test]
fn an_error_leaves_the_stream_as_it_was() {
	let layout = ChannelLayout::Surround51;
	let mut encoder = Encoder::new(SampleRate::Hz48000, layout, 320_000).unwrap();
	let mut other = Encoder::new(SampleRate::Hz48000, layout, 320_000).unwrap();
	let mut unit = vec![0xaa; encoder.max_packet_len()];
	for index in 0..12 {
		let samples = frame(index, 6);
		// The last channel is read after the others.
		for (at, bad) in [
			(5, f32::NAN),
			(6 * 700 + 5, f32::INFINITY),
			(3, f32::NEG_INFINITY),
			(0, 65537.0),
		] {
			let mut samples = frame(index + 50, 6);
			samples[at] = bad;
			assert_eq!(
				encoder.encode_interleaved(&samples, &mut unit),
				Err(EncodeError::Sample)
			);
			let planes: Vec<Vec<f32>> = (0..6)
				.map(|it| samples[it..].iter().step_by(6).copied().collect())
				.collect();
			let mut planes: Vec<&[f32]> = planes.iter().map(Vec::as_slice).collect();
			assert_eq!(encoder.encode_planar(&planes, &mut unit), Err(EncodeError::Sample));
			planes.pop();
			assert_eq!(encoder.encode_planar(&planes, &mut unit), Err(EncodeError::Size));
			planes.push(&samples[..FRAME - 1]);
			assert_eq!(encoder.encode_planar(&planes, &mut unit), Err(EncodeError::Size));
		}
		for length in [0, 1, samples.len() - 1] {
			assert_eq!(
				encoder.encode_interleaved(&samples[..length], &mut unit),
				Err(EncodeError::Size)
			);
		}
		let short = unit.len() - 1;
		assert_eq!(
			encoder.encode_interleaved(&samples, &mut unit[..short]),
			Err(EncodeError::Size)
		);
		assert!(unit.iter().all(|&it| it == 0xaa));
		assert_eq!(encode(&mut encoder, &samples), encode(&mut other, &samples));
	}
}

#[test]
fn nothing_past_the_unit_is_written() {
	let mut encoder = Encoder::new(SampleRate::Hz44100, ChannelLayout::Stereo, 128_000).unwrap();
	let mut unit = vec![0xaa; encoder.max_packet_len() + 100];
	for index in 0..10 {
		unit.fill(0xaa);
		let length = encoder.encode_interleaved(&frame(index, 2), &mut unit).unwrap();
		assert!(unit[length..].iter().all(|&it| it == 0xaa));
	}
}

#[test]
fn a_reset_starts_over() {
	let mut encoder = Encoder::new(SampleRate::Hz32000, ChannelLayout::Stereo, 96_000).unwrap();
	let run = |encoder: &mut Encoder| (0..6).map(|it| encode(encoder, &frame(it, 2))).collect::<Vec<_>>();
	let first = run(&mut encoder);
	assert_ne!(run(&mut encoder), first);
	encoder.reset();
	assert_eq!(run(&mut encoder), first);
}

/// One mono frame, small enough for Miri to run both ways.
#[test]
fn one_frame_round_trips() {
	let mut encoder = Encoder::new(SampleRate::Hz16000, ChannelLayout::Mono, 32_000).unwrap();
	let mut decoder = Decoder::new(&encoder.config()).unwrap();
	let unit = encode(&mut encoder, &frame(0, 1));
	let mut out = [0.0; FRAME];
	assert_eq!(decoder.decode_interleaved(&unit, &mut out), Ok(FRAME));
	assert!(out.iter().any(|&x| x != 0.0));
}
