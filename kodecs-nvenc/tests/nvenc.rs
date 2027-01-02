//! NVENC on real hardware, checked by decoding: `just nvidia` runs these on an NVIDIA GPU.

use std::{
	num::{NonZeroU32, NonZeroUsize},
	sync::Arc,
};

use kodecs_nvenc::{
	cuda::{self, Buffer, Size},
	decode::{self, Decoder},
	encode::{Codec, Color, Config, Encoder, Error, Force, Framerate, Preset, Profile, QualityLevel, Rate},
};

fn download(buffer: &cuda::Buffer) -> Vec<u8> {
	let mut out = Vec::new();
	buffer.download(&mut out).unwrap();
	out
}

/// An encoded picture.
struct Unit {
	data: Vec<u8>,
	keyframe: bool,
}

/// Encode one picture from start to finish, after which `input` can be written again.
fn encode(encoder: &mut Encoder, input: &Arc<Buffer>, force: Force) -> Unit {
	encoder.submit(input.clone(), force).unwrap();
	let mut data = Vec::new();
	let keyframe = encoder.receive(&mut data).unwrap().unwrap().keyframe;
	Unit { data, keyframe }
}

fn upload(input: &mut Arc<Buffer>, nv12: &[u8]) {
	Arc::get_mut(input).unwrap().upload(nv12).unwrap();
}

const SIZE: Size = Size::new(320, 240);

fn quality() -> Rate {
	Rate::Quality {
		level: QualityLevel::new(15).unwrap(),
		bitrate: NonZeroU32::new(20_000_000).unwrap(),
		buffer: NonZeroU32::new(2_000_000).unwrap(),
	}
}

fn config(codec: Codec, rate: Rate) -> Config {
	Config::new(
		codec,
		SIZE,
		Framerate::new(NonZeroU32::new(30).unwrap(), NonZeroU32::new(1).unwrap()),
		rate,
		Color::BT601,
	)
}

/// A gradient that moves with each picture, over chroma that differs by plane and column.
fn picture(index: usize) -> Vec<u8> {
	picture_of(SIZE, index)
}

fn picture_of(size: Size, index: usize) -> Vec<u8> {
	let (width, height) = (size.width as usize, size.height as usize);
	let luma = (0..width * height).map(|i| ((i % width + i / width + index * 8) / 4 + 40) as u8);
	let chroma = (0..width * height / 2).map(|i| match i % 2 {
		0 => (90 + i % width / 8 % 128) as u8,
		_ => (160 - i % width / 8 % 128) as u8,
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

/// Page-locked staging copies can be queued and then read after their event completes.
#[test]
#[ignore = "requires an NVIDIA GPU with CUDA and its driver"]
fn pinned_staging_round_trips() {
	let cuda = cuda::open(0).expect("an NVIDIA GPU");
	let expected = picture(0);
	let mut source = cuda::Pinned::new(&cuda, SIZE).unwrap();
	source.as_mut_slice().unwrap().copy_from_slice(&expected);
	let mut target = cuda::Pinned::new(&cuda, SIZE).unwrap();
	let mut buffer = Buffer::new(&cuda, SIZE).unwrap();
	buffer.upload_pinned(&source).unwrap();
	buffer.download_pinned(&mut target).unwrap();
	assert_eq!(target.as_slice().unwrap(), expected.as_slice());

	// A borrowed upload permits immediate reuse of its source, even when page-locked.
	source.as_mut_slice().unwrap().fill(42);
	buffer.upload(source.as_slice().unwrap()).unwrap();
	source.as_mut_slice().unwrap().fill(0);
	drop(source);
	buffer.download_pinned(&mut target).unwrap();
	assert!(target.as_slice().unwrap().iter().all(|&sample| sample == 42));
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
fn decoded(codec: Codec, units: &[Unit]) -> Vec<Vec<u8>> {
	let codec = match codec {
		Codec::H265 => decode::Codec::H265,
		Codec::Av1 => decode::Codec::Av1,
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
			let mut config = config(codec, quality());
			config.preset = preset;
			config.gop = NonZeroU32::new(5);
			let mut encoder = Encoder::open(&cuda, &config).unwrap();
			let mut input = Arc::new(Buffer::new(&cuda, SIZE).unwrap());
			let units: Vec<_> = (0..12)
				.map(|index| {
					upload(&mut input, &picture(index));
					let force = if index == 7 { Force::Idr } else { Force::None };
					encode(&mut encoder, &input, force)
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
			let mut config = config(codec, quality());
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
	const HIGH: NonZeroU32 = NonZeroU32::new(12_000_000).unwrap();
	const PICTURES: usize = 60;
	let cuda = cuda::open(0).expect("an NVIDIA GPU");
	let buffer = NonZeroU32::new(HIGH.get() / 10).unwrap();
	for rate in [
		Rate::Constant { bitrate: HIGH, buffer },
		Rate::Quality {
			level: QualityLevel::new(20).unwrap(),
			bitrate: HIGH,
			buffer,
		},
	] {
		let mut encoder = Encoder::open(&cuda, &config(Codec::H265, rate)).unwrap();
		let mut input = Arc::new(Buffer::new(&cuda, SIZE).unwrap());
		let measured = [HIGH, NonZeroU32::new(HIGH.get() / 4).unwrap(), HIGH].map(|bitrate| {
			encoder.set_bitrate(bitrate).unwrap();
			let mut bits = 0;
			for index in 0..PICTURES {
				upload(&mut input, &noise(index));
				let encoded = encode(&mut encoder, &input, Force::None);
				// The first picture is one, and the first few still answer to the last bitrate.
				if index >= PICTURES / 2 {
					assert!(!encoded.keyframe);
					bits += encoded.data.len() * 8;
				}
			}
			let measured = bits * 30 / (PICTURES / 2);
			println!("{rate:?} at {bitrate}: {measured}");
			assert!(
				measured <= bitrate.get() as usize,
				"{measured} bits per second at {bitrate}"
			);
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
	let mut input = Arc::new(Buffer::new(&cuda, SIZE).unwrap());
	upload(&mut input, &picture(0));
	let codec = Codec::H264(Profile::High);
	let unit = std::thread::scope(|scope| {
		let encode = || {
			let mut encoder = Encoder::open(&cuda, &config(codec, quality())).unwrap();
			encode(&mut encoder, &input, Force::None)
		};
		scope.spawn(encode).join().unwrap()
	});
	assert!(mean_error(&decoded(codec, &[unit])[0], &picture(0)) < 1.0);
}

/// Three pictures at a time come back in order, each with its own input, and decode to what went in.
/// The encoder takes more after a flush.
#[test]
#[ignore = "requires an NVIDIA GPU with NVENC, NVDEC, and its driver"]
fn three_in_flight_receive_in_order() {
	const PICTURES: usize = 15;
	let size = Size::new(1920, 1088);
	let pictures: Vec<_> = (0..PICTURES).map(|index| picture_of(size, index)).collect();
	let cuda = cuda::open(0).expect("an NVIDIA GPU");
	for codec in [Codec::H264(Profile::High), Codec::H265] {
		let mut config = config(codec, quality());
		config.size = size;
		config.queue_depth = NonZeroUsize::new(3).unwrap();
		let mut encoder = Encoder::open(&cuda, &config).unwrap();
		// Uploading waits for the GPU, which would finish the pictures in flight.
		let inputs: Vec<_> = pictures
			.iter()
			.map(|picture| {
				let mut input = Arc::new(Buffer::new(&cuda, size).unwrap());
				upload(&mut input, picture);
				input
			})
			.collect();
		let mut units = Vec::new();
		let mut receive = |encoder: &mut Encoder| {
			// Appended after what is there already.
			let mut data = vec![0xAA];
			let encoded = encoder.receive(&mut data).unwrap().expect("a picture was submitted");
			assert!(Arc::ptr_eq(&encoded.input, &inputs[units.len()]));
			assert_eq!(data.remove(0), 0xAA);
			units.push(Unit {
				data,
				keyframe: encoded.keyframe,
			});
		};
		for (index, input) in inputs.iter().enumerate() {
			if encoder.is_full() {
				receive(&mut encoder);
			}
			let force = if matches!(index, 7 | 8) {
				Force::Idr
			} else {
				Force::None
			};
			encoder.submit(input.clone(), force).unwrap();
			if index == PICTURES / 2 {
				encoder.flush().unwrap();
				assert!(encoder.is_full());
				encoder.set_bitrate(NonZeroU32::new(20_000_000).unwrap()).unwrap();
			}
		}
		encoder.flush().unwrap();
		for _ in 0..config.queue_depth.get() {
			receive(&mut encoder);
		}
		assert!(encoder.receive(&mut Vec::new()).unwrap().is_none());

		let keyframes: Vec<_> = (0..units.len()).filter(|index| units[*index].keyframe).collect();
		assert_eq!(keyframes, [0, 7, 8]);
		let decoded = decoded(codec, &units);
		assert_eq!(decoded.len(), PICTURES);
		for (index, (decoded, picture)) in decoded.iter().zip(&pictures).enumerate() {
			let error = mean_error(decoded, picture);
			assert!(error < 1.0, "{codec} picture {index}: {error}");
		}
	}
}

/// Parse an AV1 low-overhead OBU temporal unit (`outputAnnexBFormat == 0`), returning `(obu_type, payload)`
/// for every OBU and failing if any header is malformed or does not consume the whole unit.
fn obus(data: &[u8]) -> Vec<(u8, &[u8])> {
	let mut out = Vec::new();
	let mut pos = 0;
	while pos < data.len() {
		let header = data[pos];
		pos += 1;
		assert_eq!(header & 0x80, 0, "obu_forbidden_bit set at offset {}", pos - 1);
		let obu_type = (header >> 3) & 0x0f;
		let has_extension = header & 0x04 != 0;
		let has_size_field = header & 0x02 != 0;
		assert!(has_size_field, "expected low-overhead OBU with obu_has_size_field=1");
		if has_extension {
			assert!(pos < data.len(), "truncated OBU extension header");
			pos += 1;
		}
		let mut size = 0u64;
		let mut bytes = 0u32;
		loop {
			assert!(pos < data.len() && bytes < 8, "truncated or oversized OBU LEB128 size");
			let byte = data[pos];
			pos += 1;
			size |= u64::from(byte & 0x7f) << (bytes * 7);
			bytes += 1;
			if byte & 0x80 == 0 {
				break;
			}
		}
		let size = usize::try_from(size).expect("OBU size fits usize");
		let end = pos.checked_add(size).expect("OBU end offset overflow");
		assert!(
			end <= data.len(),
			"OBU type {obu_type} claims {size} bytes with only {} left",
			data.len() - pos
		);
		out.push((obu_type, &data[pos..end]));
		pos = end;
	}
	assert!(!out.is_empty(), "empty AV1 temporal unit");
	out
}

/// Full Ada+ AV1 encode -> OBU sequence header check -> NVDEC AV1 decode round-trip, including
/// presets P1..=P7, periodic and forced keyframes, dynamic `set_bitrate`, queued frames, and size caps.
fn check_av1_round_trip(cuda: &Arc<cudarc::driver::CudaContext>) {
	// Presets P1..=P7, periodic GOP=5, forced IDR at frame 7, sequence header OBU on every keyframe.
	for preset in [
		Preset::P1,
		Preset::P2,
		Preset::P3,
		Preset::P4,
		Preset::P5,
		Preset::P6,
		Preset::P7,
	] {
		let mut cfg = config(Codec::Av1, quality());
		cfg.preset = preset;
		cfg.gop = NonZeroU32::new(5);
		let mut encoder = Encoder::open(cuda, &cfg).unwrap();
		let mut input = Arc::new(Buffer::new(cuda, SIZE).unwrap());
		let units: Vec<_> = (0..12)
			.map(|index| {
				upload(&mut input, &picture(index));
				let force = if index == 7 { Force::Idr } else { Force::None };
				encode(&mut encoder, &input, force)
			})
			.collect();
		let keyframes: Vec<_> = (0..units.len()).filter(|index| units[*index].keyframe).collect();
		assert_eq!(keyframes, [0, 5, 7], "AV1 {preset:?}");

		for (index, unit) in units.iter().enumerate() {
			let parsed = obus(&unit.data);
			let seq_hdr = parsed.iter().find(|(kind, _)| *kind == 1);
			assert_eq!(
				seq_hdr.is_some(),
				unit.keyframe,
				"AV1 {preset:?} picture {index}: OBU types {:?}",
				parsed.iter().map(|(kind, _)| *kind).collect::<Vec<_>>()
			);
			if let Some((_, payload)) = seq_hdr {
				assert!(!payload.is_empty(), "empty AV1 sequence header OBU");
				// First 3 bits of sequence_header_obu() are `seq_profile` (0 = Main).
				assert_eq!(payload[0] >> 5, 0, "expected AV1 Main profile (seq_profile == 0)");
			}
			// Every temporal unit carries a frame (`OBU_FRAME_HEADER` = 3 or `OBU_FRAME` = 6).
			assert!(
				parsed.iter().any(|(kind, _)| matches!(*kind, 3 | 6)),
				"AV1 {preset:?} picture {index} missing frame OBU"
			);
		}

		for start in keyframes {
			let decoded = decoded(Codec::Av1, &units[start..]);
			assert_eq!(decoded.len(), units.len() - start);
			for (index, decoded) in decoded.iter().enumerate() {
				let error = mean_error(decoded, &picture(start + index));
				assert!(error < 1.0, "AV1 {preset:?} picture {}: {error}", start + index);
			}
		}
	}

	// Dynamic bitrate reconfigure without forcing a keyframe.
	const HIGH: NonZeroU32 = NonZeroU32::new(12_000_000).unwrap();
	const PICTURES: usize = 60;
	let buffer = NonZeroU32::new(HIGH.get() / 10).unwrap();
	for rate in [
		Rate::Constant { bitrate: HIGH, buffer },
		Rate::Quality {
			level: QualityLevel::new(20).unwrap(),
			bitrate: HIGH,
			buffer,
		},
	] {
		let mut encoder = Encoder::open(cuda, &config(Codec::Av1, rate)).unwrap();
		let mut input = Arc::new(Buffer::new(cuda, SIZE).unwrap());
		let measured = [HIGH, NonZeroU32::new(HIGH.get() / 4).unwrap(), HIGH].map(|bitrate| {
			encoder.set_bitrate(bitrate).unwrap();
			let mut bits = 0;
			for index in 0..PICTURES {
				upload(&mut input, &noise(index));
				let encoded = encode(&mut encoder, &input, Force::None);
				if index >= PICTURES / 2 {
					assert!(!encoded.keyframe);
					bits += encoded.data.len() * 8;
				}
			}
			let measured = bits * 30 / (PICTURES / 2);
			assert!(
				measured <= bitrate.get() as usize,
				"AV1 {rate:?}: {measured} bits per second at {bitrate}"
			);
			measured
		});
		let [before, low, after] = measured;
		assert!(low * 2 < before && low * 2 < after, "AV1 {measured:?}");
	}

	// Three pictures in flight, forced keyframes, flush, set_bitrate, and NVDEC AV1 decode in order.
	let size = Size::new(1280, 720);
	let pictures: Vec<_> = (0..12).map(|index| picture_of(size, index)).collect();
	let mut cfg = config(Codec::Av1, quality());
	cfg.size = size;
	cfg.queue_depth = NonZeroUsize::new(3).unwrap();
	let mut encoder = Encoder::open(cuda, &cfg).unwrap();
	let inputs: Vec<_> = pictures
		.iter()
		.map(|picture| {
			let mut input = Arc::new(Buffer::new(cuda, size).unwrap());
			upload(&mut input, picture);
			input
		})
		.collect();
	let mut units = Vec::new();
	let mut receive = |encoder: &mut Encoder| {
		let mut data = Vec::new();
		let encoded = encoder.receive(&mut data).unwrap().expect("a picture was submitted");
		assert!(Arc::ptr_eq(&encoded.input, &inputs[units.len()]));
		units.push(Unit {
			data,
			keyframe: encoded.keyframe,
		});
	};
	for (index, input) in inputs.iter().enumerate() {
		if encoder.is_full() {
			receive(&mut encoder);
		}
		let force = if matches!(index, 6 | 7) {
			Force::Idr
		} else {
			Force::None
		};
		encoder.submit(input.clone(), force).unwrap();
		if index == 6 {
			encoder.flush().unwrap();
			encoder.set_bitrate(NonZeroU32::new(20_000_000).unwrap()).unwrap();
		}
	}
	encoder.flush().unwrap();
	for _ in 0..cfg.queue_depth.get() {
		receive(&mut encoder);
	}
	assert!(encoder.receive(&mut Vec::new()).unwrap().is_none());
	let keyframes: Vec<_> = (0..units.len()).filter(|index| units[*index].keyframe).collect();
	assert_eq!(keyframes, [0, 6, 7]);
	for (index, unit) in units.iter().enumerate() {
		let parsed = obus(&unit.data);
		let has_seq = parsed.iter().any(|(kind, _)| *kind == 1);
		assert_eq!(has_seq, unit.keyframe, "AV1 queued picture {index}");
	}
	let decoded = decoded(Codec::Av1, &units);
	assert_eq!(decoded.len(), pictures.len());
	for (index, (decoded, picture)) in decoded.iter().zip(&pictures).enumerate() {
		let error = mean_error(decoded, picture);
		assert!(error < 1.0, "AV1 queued picture {index}: {error}");
	}

	// Reported AV1 minimum and maximum size limits.
	let open = |width, height| {
		let mut cfg = config(Codec::Av1, quality());
		cfg.size = Size::new(width, height);
		Encoder::open(cuda, &cfg)
	};
	let Err(Error::BelowMinimum { minimum, .. }) = open(2, 2) else {
		panic!("opened a 2x2 AV1 encoder");
	};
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

/// Pre-Ada GPUs lack AV1 NVENC and must refuse cleanly with `Error::Unsupported` without leaking
/// sessions, slots, or surfaces.
fn check_av1_pre_ada_refusal(cuda: &Arc<cudarc::driver::CudaContext>) {
	// More attempts than a GeForce concurrent session cap to catch leaked sessions.
	for attempt in 0..8 {
		let refused = Encoder::open(cuda, &config(Codec::Av1, quality()));
		assert!(
			matches!(&refused, Err(Error::Unsupported(reason)) if reason.contains("AV1")),
			"attempt {attempt}: expected Error::Unsupported for AV1 on pre-Ada GPU, got {refused:?}"
		);
	}
	// An H.264 encode still opens and succeeds right after repeated AV1 refusals.
	let mut h264 = Encoder::open(cuda, &config(Codec::H264(Profile::High), quality())).unwrap();
	let mut input = Arc::new(Buffer::new(cuda, SIZE).unwrap());
	upload(&mut input, &picture(0));
	let unit = encode(&mut h264, &input, Force::None);
	assert!(unit.keyframe);
	assert!(mean_error(&decoded(Codec::H264(Profile::High), &[unit])[0], &picture(0)) < 1.0);
}

/// On Ada+ GPUs (SM 8.9+), AV1 encodes low-overhead OBUs with a sequence header OBU on every
/// keyframe and round-trips through NVDEC AV1 decode. On pre-Ada GPUs (SM < 8.9), opening AV1
/// fails cleanly with `Error::Unsupported` without leaking sessions or surfaces. Set
/// `KODECS_NVENC_REQUIRE_AV1=1` to fail loudly if the GPU is pre-Ada.
#[test]
#[ignore = "requires an NVIDIA GPU with NVENC, NVDEC, and its driver"]
fn av1_round_trips_or_refuses_pre_ada() {
	let cuda = cuda::open(0).expect("an NVIDIA GPU");
	let (major, minor) = cuda.compute_capability().expect("CUDA compute capability");
	let name = cuda.name().unwrap_or_else(|_| "unknown".into());
	println!("GPU: {name} (SM {major}.{minor})");
	let require_av1 = std::env::var_os("KODECS_NVENC_REQUIRE_AV1").is_some_and(|v| !v.is_empty() && v != "0");
	if (major, minor) >= (8, 9) {
		check_av1_round_trip(&cuda);
	} else if require_av1 {
		panic!(
			"KODECS_NVENC_REQUIRE_AV1 is set, but GPU {name} (SM {major}.{minor}) is pre-Ada (< 8.9) and lacks AV1 NVENC"
		);
	} else {
		check_av1_pre_ada_refusal(&cuda);
	}
}
