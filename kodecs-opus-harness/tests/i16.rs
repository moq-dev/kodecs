//! Signed PCM parity against the scalar libopus 1.6.1 entry points.

use kodecs_opus::{Decoder, Encoder};
use kodecs_opus_harness::libopus::{Build, Library};
use kodecs_opus_harness::stream::{Mode, SPECS};
use kodecs_opus_harness::{
	Application, Decode, DecoderConfig, Encode, EncoderConfig, MAX_FRAME, Mapping, Signal, Version, vectors,
};

fn reference() -> &'static Library {
	Library::load(Version::V1_6_1, Build::Scalar)
}

fn compare<'a>(config: &DecoderConfig, packets: impl Iterator<Item = &'a [u8]>) {
	let channels = config.mapping.table.len();
	let mut ours = Decoder::new(config.sample_rate, &config.mapping).unwrap();
	ours.set_gain(config.gain).unwrap();
	let mut c = reference().decoder(config).unwrap();
	let mut actual = vec![0; MAX_FRAME * channels];
	let mut expected = actual.clone();
	for (i, packet) in packets.enumerate() {
		let n = c.decode_i16(packet, &mut expected).unwrap();
		assert_eq!(ours.decode(packet, &mut actual).unwrap(), n, "packet {i}");
		assert_eq!(ours.final_range(), c.final_range().unwrap());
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
	let mut ours = Decoder::new(config.sample_rate, &config.mapping).unwrap();
	ours.set_gain(config.gain).unwrap();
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
	let mut actual = [0; 960];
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
		let n = raw.decode(frame, &mut oracle).unwrap();
		clipped |= oracle.iter().any(|x| x.abs() > 1.0);
		if matches!(i % 24, 3 | 10) {
			let mut floats = [0.0; 960];
			assert_eq!(
				ours.decode_float(frame, &mut floats).unwrap(),
				c.decode(frame, &mut oracle).unwrap()
			);
			assert_eq!(floats, oracle);
		} else {
			assert_eq!(ours.decode(frame, &mut actual).unwrap(), n);
			assert_eq!(c.decode_i16(frame, &mut expected).unwrap(), n);
			assert_eq!(actual, expected, "frame {i}");
		}
	}
	assert!(clipped, "exercise samples beyond full scale");
}

fn encoder(config: EncoderConfig) -> Encoder {
	let mut encoder = Encoder::new(config.sample_rate, config.channels, config.application).unwrap();
	encoder.set_bitrate(config.bitrate).unwrap();
	encoder.set_signal(config.signal).unwrap();
	encoder.set_dtx(config.dtx).unwrap();
	encoder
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
			let mut ours = encoder(config);
			let mut c = reference().encoder(&config).unwrap();
			let mut actual = [0; 1275 * 6];
			let mut expected = actual;
			for duration in [1, 2, 4, 8, 16, 24, 32, 40, 48] {
				let samples = rate as usize / 400 * duration * usize::from(channels);
				let input: Vec<_> = (0..samples).map(|n| (n * 997) as i16).collect();
				let size = c.encode_i16(&input, &mut expected).unwrap();
				let len = ours.encode(&input, &mut actual).unwrap();
				assert_eq!(
					&actual[..len],
					&expected[..size],
					"{rate} Hz {channels}ch duration {duration}"
				);
				assert_eq!(ours.final_range(), c.final_range().unwrap());
			}
		}
	}
}

#[test]
fn quiet_pcm_uses_sixteen_bits_then_float_restores_twenty_four() {
	let config = voice();
	let mut ours = encoder(config);
	let mut c = reference().encoder(&config).unwrap();
	let mut float = reference().encoder(&config).unwrap();
	let mut different_modes = false;
	for i in 0..60 {
		let pcm: Vec<i16> = (0..960)
			.map(|j| (((i * 960 + j) as f32 * 0.075).sin() * 2.0) as i16)
			.collect();
		let floats: Vec<_> = pcm.iter().map(|&x| f32::from(x) / 32768.0).collect();
		let (mut actual, mut expected, mut other) = ([0; 1275], [0; 1275], [0; 1275]);
		let (len, size) = if i < 40 {
			let size = c.encode_i16(&pcm, &mut expected).unwrap();
			let n = float.encode(&floats, &mut other).unwrap();
			different_modes |=
				Mode::of(&expected[..size]) == Some(Mode::Silk) && Mode::of(&other[..n]) == Some(Mode::Hybrid);
			(ours.encode(&pcm, &mut actual).unwrap(), size)
		} else {
			(
				ours.encode_float(&floats, &mut actual).unwrap(),
				c.encode(&floats, &mut expected).unwrap(),
			)
		};
		assert_eq!(&actual[..len], &expected[..size], "frame {i}");
	}
	assert!(different_modes, "the float depth should select hybrid instead of SILK");
}
