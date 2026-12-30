//! Signed PCM parity against the scalar libopus 1.6.1 entry points.

use kodecs_opus_harness::libopus::{Build, Library};
use kodecs_opus_harness::stream::{Mode, SPECS};
use kodecs_opus_harness::{
	Application, Decode, DecoderConfig, Encode, EncoderConfig, Implementation, MAX_FRAME, Mapping, Signal, Version,
	vectors,
};

fn reference() -> &'static Library {
	Library::load(Version::V1_6_1, Build::Scalar)
}

fn decoder(config: &DecoderConfig) -> Box<dyn Decode> {
	Implementation::KodecsOpus.decoder(config).unwrap()
}

fn encoder(config: &EncoderConfig) -> Box<dyn Encode> {
	Implementation::KodecsOpus.encoder(config).unwrap()
}

fn play_i16(decoder: &mut dyn Decode, packet: &[u8], pcm: &mut [i16]) -> Result<usize, kodecs_opus::Error> {
	if packet.is_empty() {
		decoder.conceal_i16(pcm)
	} else {
		decoder.decode_i16(packet, pcm)
	}
}

fn compare<'a>(config: &DecoderConfig, packets: impl Iterator<Item = &'a [u8]>) {
	let channels = config.mapping.table.len();
	let mut ours = decoder(config);
	let mut c = reference().decoder(config).unwrap();
	let mut expected = vec![0; MAX_FRAME * channels];
	let mut actual = expected.clone();
	for (i, packet) in packets.enumerate() {
		let n = play_i16(&mut c, packet, &mut expected).unwrap();
		actual.fill(0);
		assert_eq!(play_i16(ours.as_mut(), packet, &mut actual).unwrap(), n, "packet {i}");
		assert_eq!(ours.final_range().unwrap(), c.final_range().unwrap(), "packet {i}");
		assert_eq!(&actual[..n * channels], &expected[..n * channels], "packet {i}");
	}
}

#[test]
fn rfc8251_signed_pcm() {
	for number in 1..=vectors::COUNT {
		let packets = vectors::packets(number);
		for channels in [1, 2] {
			let config = DecoderConfig {
				sample_rate: 48_000,
				mapping: Mapping::family0(channels).unwrap(),
				gain: 0,
			};
			compare(&config, packets.iter().map(|p| p.data.as_slice()));
		}
	}
}

#[test]
fn clipping_before_channel_mapping() {
	for spec in SPECS {
		let stream = spec.reference();
		let mut config = stream.decoder(12 * 256);
		// Include a repeated channel and explicit silence.
		config.mapping.table.extend([0, 255]);
		compare(&config, stream.packets.iter().take(32).map(Vec::as_slice));
	}
}

/// One stream whose channels aren't the output's in order must not take the path that skips routing.
#[test]
fn single_streams_route_their_channels() {
	for spec in SPECS.iter().filter(|spec| spec.reference().mapping.streams == 1) {
		let stream = spec.reference();
		// Loud enough to clip.
		for (coupled, table) in [
			(1, vec![0]),
			(1, vec![1]),
			(1, vec![1, 0]),
			(1, vec![0, 0]),
			(0, vec![0, 0]),
		] {
			let config = DecoderConfig {
				mapping: Mapping {
					streams: 1,
					coupled,
					table,
				},
				..stream.decoder(12 * 256)
			};
			// Lose a few packets.
			let packets = stream.packets.iter().take(48).enumerate();
			compare(
				&config,
				packets.map(|(i, packet)| if i % 11 == 7 { &[][..] } else { packet }),
			);
		}
	}
}

fn voice() -> EncoderConfig {
	EncoderConfig {
		sample_rate: 48_000,
		channels: 1,
		application: Application::Voip,
		signal: Signal::Voice,
		dtx: false,
		bitrate: 24_000,
	}
}

#[test]
fn clip_curve_across_packets_loss_dtx_float_and_reset() {
	let config = DecoderConfig {
		sample_rate: 48_000,
		mapping: Mapping::family0(1).unwrap(),
		gain: 6 * 256,
	};
	let mut c = reference().decoder(&config).unwrap();
	let mut ours = decoder(&config);
	let mut encoder = reference()
		.encoder(&EncoderConfig {
			application: Application::Audio,
			signal: Signal::Music,
			bitrate: 96_000,
			..voice()
		})
		.unwrap();
	let mut packet = [0; 1275];
	let mut expected = [0; 960];
	// Compare every packet to a second, all-float decoder to prove the
	// source exceeds full scale before the integer API clips it.
	let mut raw = reference().decoder(&config).unwrap();
	let mut clipped = false;
	for i in 0..96 {
		let input: Vec<_> = (0..960)
			.map(|j| if (i * 960 + j) % 382 < 191 { i16::MAX } else { i16::MIN })
			.collect();
		let bytes = encoder.encode_i16(&input, &mut packet).unwrap();
		let coded = &packet[..bytes];
		assert_eq!(Mode::of(coded), Some(Mode::Celt));
		let frame = match i % 24 {
			6 | 10 => &[][..],
			14 => &coded[..1],
			17 => &coded[..2],
			_ => coded,
		};
		if i % 24 == 20 {
			raw.reset().unwrap();
			c.reset().unwrap();
			ours.reset().unwrap();
		}
		let mut oracle = [0.0; 960];
		let play = |decoder: &mut dyn Decode, pcm: &mut [f32]| {
			if frame.is_empty() {
				decoder.conceal(pcm)
			} else {
				decoder.decode(frame, pcm)
			}
		};
		let n = play(&mut raw, &mut oracle).unwrap();
		clipped |= oracle.iter().any(|x| x.abs() > 1.0);
		if matches!(i % 24, 3 | 10) {
			assert_eq!(play(&mut c, &mut oracle).unwrap(), n);
			let mut floats = [0.0; 960];
			assert_eq!(play(ours.as_mut(), &mut floats).unwrap(), n, "frame {i}");
			assert_eq!(floats, oracle, "frame {i}");
		} else {
			assert_eq!(play_i16(&mut c, frame, &mut expected).unwrap(), n);
			let mut actual = [0; 960];
			assert_eq!(play_i16(ours.as_mut(), frame, &mut actual).unwrap(), n, "frame {i}");
			assert_eq!(actual, expected, "frame {i}");
		}
		assert_eq!(ours.final_range().unwrap(), c.final_range().unwrap(), "frame {i}");
	}
	assert!(clipped, "exercise samples beyond full scale");
}

#[test]
fn integer_encodes_at_every_duration_and_rate() {
	for rate in [8_000, 12_000, 16_000, 24_000, 48_000] {
		for channels in [1, 2] {
			let config = EncoderConfig {
				sample_rate: rate,
				channels,
				bitrate: 24_000 * u32::from(channels),
				..voice()
			};
			let mut ours = encoder(&config);
			let mut c = reference().encoder(&config).unwrap();
			let mut expected = [0; 1275 * 6];
			for duration in [1, 2, 4, 8, 16, 24, 32, 40, 48] {
				let samples = rate as usize / 400 * duration * usize::from(channels);
				let input: Vec<_> = (0..samples).map(|n| (n * 997) as i16).collect();
				let size = c.encode_i16(&input, &mut expected).unwrap();
				let mut actual = [0; 1275 * 6];
				let len = ours.encode_i16(&input, &mut actual).unwrap();
				assert_eq!(
					&actual[..len],
					&expected[..size],
					"{rate} Hz {channels}ch duration {duration}"
				);
				assert_eq!(ours.final_range().unwrap(), c.final_range().unwrap());
			}
		}
	}
}

#[test]
fn quiet_pcm_uses_sixteen_bits_then_float_restores_twenty_four() {
	let config = voice();
	let mut ours = encoder(&config);
	let mut c = reference().encoder(&config).unwrap();
	let mut float = reference().encoder(&config).unwrap();
	let mut different_modes = false;
	for i in 0..60 {
		let pcm: Vec<i16> = (0..960)
			.map(|j| (((i * 960 + j) as f32 * 0.075).sin() * 2.0) as i16)
			.collect();
		let floats: Vec<_> = pcm.iter().map(|&x| f32::from(x) / 32768.0).collect();
		let (mut expected, mut other) = ([0; 1275], [0; 1275]);
		let size = if i < 40 {
			let size = c.encode_i16(&pcm, &mut expected).unwrap();
			let n = float.encode(&floats, &mut other).unwrap();
			different_modes |=
				Mode::of(&expected[..size]) == Some(Mode::Silk) && Mode::of(&other[..n]) == Some(Mode::Hybrid);
			size
		} else {
			c.encode(&floats, &mut expected).unwrap()
		};
		let mut actual = [0; 1275];
		let len = if i < 40 {
			ours.encode_i16(&pcm, &mut actual).unwrap()
		} else {
			ours.encode(&floats, &mut actual).unwrap()
		};
		assert_eq!(&actual[..len], &expected[..size], "frame {i}");
		assert_eq!(ours.final_range().unwrap(), c.final_range().unwrap(), "frame {i}");
	}
	assert!(different_modes, "the float depth should select hybrid instead of SILK");
}

#[test]
fn hostile_packets_and_extreme_gains_match_libopus() {
	let mut rng = 0x517c_c1b7_2722_0a95u64;
	let mut next = move || {
		rng ^= rng << 13;
		rng ^= rng >> 7;
		rng ^= rng << 17;
		rng
	};
	for gain in [0, i16::MAX, i16::MIN] {
		let config = DecoderConfig {
			sample_rate: 48_000,
			mapping: Mapping::family0(2).unwrap(),
			gain,
		};
		let mut c = reference().decoder(&config).unwrap();
		let mut ours = decoder(&config);
		let mut expected = vec![0i16; MAX_FRAME * 2];
		let mut actual = expected.clone();
		let mut last = 960;
		for index in 0..400 {
			let roll = next();
			let packet: Vec<u8> = if roll.is_multiple_of(8) {
				Vec::new()
			} else {
				let toc = (roll >> 8) as u8;
				let len = (roll >> 24) as usize % 120;
				std::iter::once(toc).chain((0..len).map(|_| next() as u8)).collect()
			};
			let room = match roll % 16 {
				0 => 0,
				1 => 119,
				2 => 120,
				_ if packet.is_empty() => last,
				_ => MAX_FRAME,
			};
			let want = play_i16(&mut c, &packet, &mut expected[..room * 2]);
			if let Ok(samples) = want
				&& !packet.is_empty()
			{
				last = samples;
			}
			let got = play_i16(ours.as_mut(), &packet, &mut actual[..room * 2]);
			assert_eq!(got, want, "gain {gain} packet {index}");
			if let Ok(samples) = want {
				assert_eq!(
					ours.final_range().unwrap(),
					c.final_range().unwrap(),
					"gain {gain} packet {index}"
				);
				assert_eq!(
					&actual[..samples * 2],
					&expected[..samples * 2],
					"gain {gain} packet {index}"
				);
			}
		}
	}
}

#[test]
fn integer_encode_edges_and_dtx_match_libopus() {
	let config = EncoderConfig {
		application: Application::Audio,
		signal: Signal::Auto,
		dtx: true,
		bitrate: 32_000,
		channels: 2,
		..voice()
	};
	let mut c = reference().encoder(&config).unwrap();
	let mut ours = encoder(&config);
	let mut expected = [0; 1275 * 6];
	let mut actual = expected;

	// Invalid frame lengths and tiny packet buffers fail identically.
	for bad_len in [0, 1, 239, 360 * 2, 5761 * 2] {
		let input = vec![0i16; bad_len];
		let want = c.encode_i16(&input, &mut expected);
		assert_eq!(ours.encode_i16(&input, &mut actual), want, "len {bad_len}");
	}
	let loud: Vec<i16> = (0..960 * 2)
		.map(|n| if n % 17 < 8 { i16::MAX } else { i16::MIN })
		.collect();
	for room in [0, 1, 2, 4, 16] {
		let want = c.encode_i16(&loud, &mut expected[..room]);
		assert_eq!(ours.encode_i16(&loud, &mut actual[..room]), want, "room {room}");
	}

	// Active extremes followed by silence trigger DTX identically.
	let silence = vec![0i16; 960 * 2];
	let mut saw_dtx = false;
	for i in 0..40 {
		let input = if i < 6 { &loud } else { &silence };
		let size = c.encode_i16(input, &mut expected).unwrap();
		saw_dtx |= c.in_dtx().unwrap();
		let len = ours.encode_i16(input, &mut actual).unwrap();
		assert_eq!(&actual[..len], &expected[..size], "frame {i}");
		assert_eq!(ours.final_range().unwrap(), c.final_range().unwrap());
		assert_eq!(ours.in_dtx().unwrap(), c.in_dtx().unwrap());
	}
	assert!(saw_dtx, "silence must enter DTX");
}
