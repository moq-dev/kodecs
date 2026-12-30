#![cfg(target_os = "windows")]

use kodecs_mediafoundation::{
	Codec, Config, DecodedFrame, Decoder, EncodedFrame, Encoder, Error, FrameRate, Mode, Nv12Frame, Profile,
	RateControl,
};
use std::num::NonZeroU32;

/// Coded as 368 rows, so decoding has to crop.
const SIZE: (u32, u32) = (640, 360);

fn nz(value: u32) -> NonZeroU32 {
	NonZeroU32::new(value).unwrap()
}

fn config(profile: Profile, (width, height): (u32, u32)) -> Config {
	let rate = FrameRate {
		numerator: nz(30),
		denominator: nz(1),
	};
	Config::new(profile, nz(width), nz(height), rate, RateControl::Capped(nz(4_000_000)))
}

/// Smooth gradients that move with `index`, distinct in every plane.
fn picture((width, height): (u32, u32), index: u32) -> Vec<u8> {
	let luma = (0..height).flat_map(|y| (0..width).map(move |x| (40 + (x + y + index * 8) % 512 / 4) as u8));
	let chroma = (0..height / 2).flat_map(|y| {
		(0..width / 2).flat_map(move |x| [(80 + x * 64 / width + index) as u8, (150 + y * 64 / height) as u8])
	});
	luma.chain(chroma).collect()
}

fn frame((width, height): (u32, u32), data: &[u8]) -> Nv12Frame<'_> {
	Nv12Frame {
		width: nz(width),
		height: nz(height),
		stride: width as usize,
		data,
	}
}

/// Timestamps no frame clock would produce, so they must come from the caller.
fn stamp(index: u32) -> i64 {
	i64::from(index) * 7_777 - 1_000_000
}

fn encode(config: &Config, size: (u32, u32), count: u32, keyframes: &[u32]) -> Vec<EncodedFrame> {
	let mut encoder = Encoder::open(config).expect("hardware encoder");
	let mut encoded = Vec::new();
	for index in 0..count {
		let data = picture(size, index);
		encoded.extend(
			encoder
				.encode(frame(size, &data), stamp(index), keyframes.contains(&index))
				.unwrap(),
		);
	}
	encoded.extend(encoder.flush().unwrap());
	encoded
}

fn decode(decoder: &mut Decoder, encoded: &[EncodedFrame]) -> Vec<DecodedFrame> {
	let mut decoded = Vec::new();
	for unit in encoded {
		decoded.extend(decoder.decode(&unit.data, unit.timestamp).unwrap());
	}
	decoded.extend(decoder.flush().unwrap());
	decoded
}

fn psnr(a: &[u8], b: &[u8]) -> f64 {
	assert_eq!(a.len(), b.len());
	let error: f64 = a
		.iter()
		.zip(b)
		.map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2))
		.sum();
	10.0 * (255.0 * 255.0 * a.len() as f64 / error.max(1.0)).log10()
}

/// Every picture came back once, in order, uncropped padding and all planes intact.
fn check(decoded: &[DecodedFrame], size: (u32, u32), indices: impl Iterator<Item = u32>) {
	let indices: Vec<u32> = indices.collect();
	let stamps: Vec<i64> = decoded.iter().map(|frame| frame.timestamp).collect();
	assert_eq!(stamps, indices.iter().map(|&index| stamp(index)).collect::<Vec<_>>());
	for (frame, index) in decoded.iter().zip(indices) {
		assert_eq!((frame.texture.width().get(), frame.texture.height().get()), size);
		let (source, output) = (picture(size, index), frame.texture.to_nv12().unwrap());
		let split = (size.0 * size.1) as usize;
		for (plane, range) in [("luma", 0..split), ("chroma", split..source.len())] {
			let psnr = psnr(&source[range.clone()], &output[range]);
			assert!(psnr > 30.0, "picture {index} {plane}: {psnr:.1} dB");
		}
	}
}

fn round_trip(profile: Profile) {
	let encoded = encode(&config(profile, SIZE), SIZE, 30, &[12]);
	assert_eq!(
		encoded.iter().map(|unit| unit.timestamp).collect::<Vec<_>>(),
		(0..30).map(stamp).collect::<Vec<_>>()
	);
	for (index, unit) in encoded.iter().enumerate() {
		assert_eq!(unit.keyframe, index == 0 || index == 12, "picture {index}");
	}
	check(
		&decode(&mut Decoder::open(profile.codec()).unwrap(), &encoded),
		SIZE,
		0..30,
	);
}

/// Decode on the GPU, re-encode the textures, and decode again.
fn transcode(profile: Profile) {
	let encoded = encode(&config(profile, SIZE), SIZE, 10, &[]);
	let mut decoder = Decoder::open(profile.codec()).unwrap();
	let mut encoder = Encoder::open_d3d11(&config(profile, SIZE), decoder.device()).unwrap();
	let decoded = decode(&mut decoder, &encoded);
	let mut again = Vec::new();
	for frame in &decoded {
		again.extend(encoder.encode_texture(&frame.texture, frame.timestamp, false).unwrap());
	}
	again.extend(encoder.flush().unwrap());
	check(&decode(&mut decoder, &again), SIZE, 0..10);

	let foreign = decode(&mut Decoder::open(profile.codec()).unwrap(), &encoded);
	assert!(matches!(
		encoder.encode_texture(&foreign[0].texture, 0, false),
		Err(Error::Invalid(_))
	));
	let data = picture(SIZE, 0);
	assert!(matches!(
		encoder.encode(frame(SIZE, &data), 0, false),
		Err(Error::Invalid(_))
	));
}

/// Both sessions restart after a flush, and the decoder follows a new size
/// without one.
fn restart(profile: Profile) {
	let mut encoder = Encoder::open(&config(profile, SIZE)).unwrap();
	assert!(encoder.flush().unwrap().is_empty(), "nothing was submitted");
	let mut decoder = Decoder::open(profile.codec()).unwrap();
	for start in [0, 5] {
		let mut encoded = Vec::new();
		for index in start..start + 5 {
			let data = picture(SIZE, index);
			encoded.extend(encoder.encode(frame(SIZE, &data), stamp(index), false).unwrap());
		}
		encoded.extend(encoder.flush().unwrap());
		assert!(encoded[0].keyframe, "stream {start} starts without a keyframe");
		check(&decode(&mut decoder, &encoded), SIZE, start..start + 5);
	}

	let larger = (1280, 720);
	let mut encoded = encode(&config(profile, SIZE), SIZE, 5, &[]);
	encoded.extend(encode(&config(profile, larger), larger, 5, &[]));
	let decoded = decode(&mut decoder, &encoded);
	assert_eq!(decoded.len(), 10);
	check(&decoded[..5], SIZE, 0..5);
	check(&decoded[5..], larger, 0..5);
}

fn settings(profile: Profile) {
	let mut config = config(profile, SIZE);
	config.rate_control = RateControl::Constant(nz(1_000_000));
	config.gop = Some(nz(4));
	(config.min_qp, config.max_qp) = (Some(20), Some(40));
	let mut encoder = Encoder::open(&config).unwrap();
	let applied = encoder.applied();
	eprintln!("{profile:?}: {applied:?}");
	assert_eq!((applied.mode, applied.bitrate), (Mode::Cbr, nz(1_000_000)));
	assert!([None, Some(20)].contains(&applied.min_qp) && [None, Some(40)].contains(&applied.max_qp));

	// A refused picture leaves the session usable.
	let small = picture((320, 180), 0);
	assert!(matches!(
		encoder.encode(frame((320, 180), &small), 0, false),
		Err(Error::Invalid(_))
	));
	let mut encoded = Vec::new();
	for index in 0..12 {
		let data = picture(SIZE, index);
		encoded.extend(encoder.encode(frame(SIZE, &data), stamp(index), false).unwrap());
	}
	encoded.extend(encoder.flush().unwrap());
	for (index, unit) in encoded.iter().enumerate() {
		assert_eq!(unit.keyframe, index % 4 == 0, "picture {index}");
	}
	check(
		&decode(&mut Decoder::open(profile.codec()).unwrap(), &encoded),
		SIZE,
		0..12,
	);
}

/// Hostile input yields an error or no picture, and never hangs or runs away.
fn garbage(codec: Codec) {
	let mut decoder = Decoder::open(codec).unwrap();
	assert!(matches!(decoder.decode(&[], 0), Err(Error::Invalid(_))));
	let mut state = 1u32;
	for index in 0..600 {
		let mut unit = vec![0, 0, 0, 1];
		unit.extend((0..200).map(|_| {
			state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
			(state >> 24) as u8
		}));
		match decoder.decode(&unit, index) {
			Ok(frames) => assert!(frames.is_empty()),
			Err(_) => {
				assert!(matches!(decoder.decode(&unit, index), Err(Error::Ended)));
				return;
			}
		}
	}
}

macro_rules! hardware {
	($($name:ident: $test:expr;)*) => {$(
		#[test]
		#[ignore = "requires Media Foundation hardware MFT"]
		fn $name() {
			$test;
		}
	)*};
}

hardware! {
	h264_round_trip: round_trip(Profile::H264High);
	h264_main_round_trip: round_trip(Profile::H264Main);
	h265_round_trip: round_trip(Profile::H265Main);
	h264_transcode: transcode(Profile::H264High);
	h265_transcode: transcode(Profile::H265Main);
	h264_restart: restart(Profile::H264High);
	h265_restart: restart(Profile::H265Main);
	h264_settings: settings(Profile::H264High);
	h265_settings: settings(Profile::H265Main);
	h264_garbage: garbage(Codec::H264);
	h265_garbage: garbage(Codec::H265);
}
