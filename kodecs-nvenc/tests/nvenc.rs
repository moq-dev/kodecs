//! NVENC on real hardware, checked by decoding: `just nvidia` runs these on an NVIDIA GPU.

use std::num::NonZeroU32;

use kodecs_nvenc::{
	cuda::{self, Buffer, Size},
	decode::{self, Decoder},
	encode::{Codec, Color, Config, Encoded, Encoder, Error, Force, Framerate, Preset, Profile, Rate},
};

fn download(buffer: &cuda::Buffer) -> Vec<u8> {
	let mut out = Vec::new();
	buffer.download(&mut out).unwrap();
	out
}

const SIZE: Size = Size::new(320, 240);

const QUALITY: Rate = Rate::Quality {
	level: 15,
	bitrate: 20_000_000,
	buffer: 2_000_000,
};

fn config(codec: Codec, rate: Rate) -> Config {
	Config::new(codec, SIZE, Framerate::new(30, 1), rate, Color::BT601)
}

/// A gradient that moves with each picture, over chroma that differs by plane and column.
fn picture(index: usize) -> Vec<u8> {
	let (width, height) = (SIZE.width as usize, SIZE.height as usize);
	let luma = (0..width * height).map(|i| ((i % width + i / width + index * 8) / 4 + 40) as u8);
	let chroma = (0..width * height / 2).map(|i| match i % 2 {
		0 => (90 + i % width / 8) as u8,
		_ => (160 - i % width / 8) as u8,
	});
	luma.chain(chroma).collect()
}

/// Noise, which takes every bit it is given.
fn noise(seed: usize) -> Vec<u8> {
	let mut state = seed as u32 * 2 + 1;
	let samples = (SIZE.width * SIZE.height * 3 / 2) as usize;
	std::iter::repeat_with(|| {
		state ^= state << 13;
		state ^= state >> 17;
		state ^= state << 5;
		state as u8
	})
	.take(samples)
	.collect()
}

/// The type of each NAL unit in an Annex B access unit, with its first payload byte.
fn nals(codec: Codec, data: &[u8]) -> Vec<(u8, u8)> {
	(0..data.len().saturating_sub(5))
		.filter(|at| data[*at..].starts_with(&[0, 0, 1]))
		.map(|at| match codec {
			Codec::H265 => (data[at + 3] >> 1 & 0x3f, data[at + 5]),
			_ => (data[at + 3] & 0x1f, data[at + 4]),
		})
		.collect()
}

/// Decode a stream on NVDEC as packed NV12.
fn decoded(codec: Codec, units: &[Encoded]) -> Vec<Vec<u8>> {
	let codec = match codec {
		Codec::H265 => decode::Codec::H265,
		_ => decode::Codec::H264,
	};
	let mut decoder = Decoder::open(&cuda::open(0).unwrap(), &decode::Config::new(codec)).unwrap();
	for unit in units {
		decoder.decode(&unit.data, 0).unwrap();
	}
	decoder.flush().unwrap();
	std::iter::from_fn(|| decoder.receive())
		.map(|picture| download(&picture.buffer))
		.collect()
}

fn mean_error(a: &[u8], b: &[u8]) -> f64 {
	let total: u64 = a.iter().zip(b).map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
	total as f64 / a.len() as f64
}

/// Every codec, profile, and preset returns each picture at once, starts a decodable group at each
/// periodic and forced keyframe, and decodes to what went in.
#[test]
#[ignore = "requires an NVIDIA GPU with NVENC, NVDEC, and its driver"]
fn every_codec_and_preset_round_trips() {
	let cuda = cuda::open(0).expect("an NVIDIA GPU");
	let mut input = Buffer::new(&cuda, SIZE).unwrap();
	for (codec, profile_idc) in [
		(Codec::H264(Profile::Baseline), 66),
		(Codec::H264(Profile::Main), 77),
		(Codec::H264(Profile::High), 100),
		(Codec::H265, 1),
	] {
		for preset in [
			Preset::P1,
			Preset::P2,
			Preset::P3,
			Preset::P4,
			Preset::P5,
			Preset::P6,
			Preset::P7,
		] {
			let mut config = config(codec, QUALITY);
			config.preset = preset;
			config.gop = NonZeroU32::new(5);
			let mut encoder = Encoder::open(&cuda, &config).unwrap();
			let units: Vec<_> = (0..12)
				.map(|index| {
					input.upload(&picture(index)).unwrap();
					let force = if index == 7 { Force::Idr } else { Force::None };
					encoder.encode(&input, force).unwrap()
				})
				.collect();
			let keyframes: Vec<_> = (0..units.len()).filter(|index| units[*index].keyframe).collect();
			assert_eq!(keyframes, [0, 5, 7], "{codec:?} {preset:?}");

			for (index, unit) in units.iter().enumerate() {
				let nals = nals(codec, &unit.data);
				let types: Vec<u8> = nals.iter().map(|(kind, _)| *kind).collect();
				let (headers, idr): (&[u8], _) = match codec {
					Codec::H265 => (&[32, 33, 34], 19..=20),
					_ => (&[7, 8], 5..=5),
				};
				assert_eq!(types.iter().any(|kind| idr.contains(kind)), unit.keyframe, "{types:?}");
				assert_eq!(
					headers.iter().all(|kind| types.contains(kind)),
					unit.keyframe,
					"{types:?}"
				);
				// profile_idc starts the H.264 SPS, and follows a byte in the H.265 one.
				if let (true, Codec::H264(_)) = (unit.keyframe, codec) {
					assert!(nals.contains(&(7, profile_idc)), "picture {index}: {nals:?}");
				}
			}

			for start in keyframes {
				let decoded = decoded(codec, &units[start..]);
				assert_eq!(decoded.len(), units.len() - start);
				for (index, decoded) in decoded.iter().enumerate() {
					let error = mean_error(decoded, &picture(start + index));
					assert!(error < 1.0, "{codec:?} {preset:?} picture {}: {error}", start + index);
				}
			}
		}
	}
}

/// The driver opens at the minimum reported, and what is below it is refused with that minimum.
#[test]
#[ignore = "requires an NVIDIA GPU with NVENC and its driver"]
fn the_reported_minimum_is_the_smallest_that_opens() {
	let cuda = cuda::open(0).expect("an NVIDIA GPU");
	for codec in [Codec::H264(Profile::High), Codec::H265] {
		let open = |width, height| {
			let mut config = config(codec, QUALITY);
			config.size = Size::new(width, height);
			Encoder::open(&cuda, &config)
		};
		let Err(Error::BelowMinimum { minimum, .. }) = open(2, 2) else {
			panic!("opened a 2x2 encoder");
		};
		println!("{codec}: {minimum}");
		let Size { width, height } = minimum;
		open(width, height).unwrap();
		for (width, height) in [(width - 2, height), (width, height - 2)] {
			let refused = open(width, height);
			assert!(matches!(refused, Err(Error::BelowMinimum { minimum: again, .. }) if again == minimum));
		}
		let refused = open(1 << 15, 1 << 15);
		assert!(
			matches!(&refused, Err(Error::Unsupported(reason)) if reason.contains("maximum")),
			"{refused:?}"
		);
	}
}

/// Both rates hold a stream that wants more to the bitrate, and follow it down and back up without a
/// keyframe.
#[test]
#[ignore = "requires an NVIDIA GPU with NVENC and its driver"]
fn a_new_bitrate_takes_effect_without_a_keyframe() {
	const HIGH: u32 = 12_000_000;
	const PICTURES: usize = 60;
	let cuda = cuda::open(0).expect("an NVIDIA GPU");
	let mut input = Buffer::new(&cuda, SIZE).unwrap();
	let buffer = HIGH / 10;
	for rate in [
		Rate::Constant { bitrate: HIGH, buffer },
		Rate::Quality {
			level: 20,
			bitrate: HIGH,
			buffer,
		},
	] {
		let mut encoder = Encoder::open(&cuda, &config(Codec::H265, rate)).unwrap();
		let measured = [HIGH, HIGH / 4, HIGH].map(|bitrate| {
			encoder.set_bitrate(bitrate).unwrap();
			let mut bits = 0;
			for index in 0..PICTURES {
				input.upload(&noise(index)).unwrap();
				let encoded = encoder.encode(&input, Force::None).unwrap();
				// The first picture is one, and the first few still answer to the last bitrate.
				if index >= PICTURES / 2 {
					assert!(!encoded.keyframe);
					bits += encoded.data.len() * 8;
				}
			}
			let measured = bits * 30 / (PICTURES / 2);
			println!("{rate:?} at {bitrate}: {measured}");
			assert!(measured <= bitrate as usize, "{measured} bits per second at {bitrate}");
			measured
		});
		let [before, low, after] = measured;
		assert!(low * 2 < before && low * 2 < after, "{measured:?}");
	}
}

/// NVENC needs no CUDA context current on the encoder's thread.
#[test]
#[ignore = "requires an NVIDIA GPU with NVENC, NVDEC, and its driver"]
fn an_encoder_runs_on_a_thread_without_the_context() {
	let cuda = cuda::open(0).expect("an NVIDIA GPU");
	let mut input = Buffer::new(&cuda, SIZE).unwrap();
	input.upload(&picture(0)).unwrap();
	let codec = Codec::H264(Profile::High);
	let unit = std::thread::scope(|scope| {
		let encode = || {
			let mut encoder = Encoder::open(&cuda, &config(codec, QUALITY)).unwrap();
			encoder.encode(&input, Force::None).unwrap()
		};
		scope.spawn(encode).join().unwrap()
	});
	assert!(mean_error(&decoded(codec, &[unit])[0], &picture(0)) < 1.0);
}
