#![cfg(target_os = "windows")]

use kodecs_mediafoundation::{
	Codec, Config, DecodedFrame, Decoder, EncodedFrame, Encoder, Error, FrameRate, Mode, Nv12Frame, Profile,
	RateControl, Texture,
};
use std::num::NonZeroU32;
use windows::Win32::{
	Foundation::HMODULE,
	Graphics::{
		Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
		Direct3D11::{
			D3D11_BIND_RENDER_TARGET, D3D11_BIND_VIDEO_ENCODER, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
			D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11CreateDevice, ID3D11Device,
		},
		Dxgi::{
			Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC},
			CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND, IDXGIFactory1,
		},
	},
};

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
		assert!(!frame.interlaced, "picture {index}");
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

/// Blocky noise that changes every picture, so up to about 2 Mbps the bitrate and
/// not the content limits its size.
fn busy((width, height): (u32, u32), index: u32) -> Vec<u8> {
	let mut state = index.wrapping_mul(0x9e37_79b9) | 1;
	let blocks: Vec<u8> = (0..(width / 8 + 1) * (height / 8 + 1))
		.map(|_| {
			state ^= state << 13;
			state ^= state >> 17;
			state ^= state << 5;
			(48 + state % 160) as u8
		})
		.collect();
	let luma = (0..height).flat_map(|y| {
		let row = &blocks[(y / 8 * (width / 8 + 1)) as usize..];
		(0..width).map(move |x| row[(x / 8) as usize])
	});
	luma.chain((0..width * height / 2).map(|_| 128)).collect()
}

/// Pictures per bitrate. The first second of each may still converge.
const SPAN: u32 = 90;

/// Encode `SPAN` busy pictures from `start` on, checking that they average the
/// applied bitrate.
fn hold(encoder: &mut Encoder, start: u32) -> Vec<EncodedFrame> {
	let mut encoded = Vec::new();
	for index in start..start + SPAN {
		let data = busy(SIZE, index);
		encoded.extend(encoder.encode(frame(SIZE, &data), stamp(index), false).unwrap());
	}
	let applied = encoder.applied();
	let settled = &encoded[30..];
	let bits = settled.iter().map(|unit| unit.data.len() * 8).sum::<usize>();
	let measured = bits as f64 * 30.0 / settled.len() as f64;
	eprintln!("{applied:?}: measured {measured:.0}");
	let ratio = measured / f64::from(applied.bitrate.get());
	assert!((0.7..1.3).contains(&ratio), "{applied:?}: measured {measured:.0}");
	encoded
}

/// The bitrate follows each change without a keyframe. Only an H.265 driver told
/// to move its peak may insert one, right at the change.
fn retune(profile: Profile, rate_control: fn(NonZeroU32) -> RateControl) {
	let mut config = config(profile, SIZE);
	config.rate_control = rate_control(nz(1_600_000));
	config.gop = Some(nz(10_000));
	let mut encoder = Encoder::open(&config).unwrap();
	let opened = encoder.applied();
	let mut encoded = Vec::new();
	for (span, rate) in (0..).zip([1_600_000, 800_000, 2_000_000, 1_000_000]) {
		// Repeating a change is harmless.
		for _ in 0..2 {
			encoder.set_bitrate(nz(rate)).unwrap();
		}
		let applied = encoder.applied();
		assert_eq!((applied.mode, applied.bitrate), (opened.mode, nz(rate)));
		// Three frames at 30 per second, or as opened if the MFT cannot change it.
		let scaled = opened.buffer.map(|_| nz(rate / 80));
		assert!([opened.buffer, scaled].contains(&applied.buffer), "{applied:?}");
		encoded.extend(hold(&mut encoder, span * SPAN));
	}
	encoded.extend(encoder.flush().unwrap());
	assert_eq!(encoded.len(), 4 * SPAN as usize);
	let may_insert = profile == Profile::H265Main && opened.mode == Mode::PeakConstrainedVbr;
	for (index, unit) in encoded.iter().enumerate() {
		let inserted = may_insert && index % SPAN as usize == 0;
		assert!(unit.keyframe == (index == 0) || inserted, "picture {index}");
	}
}

/// A raise the opening rate buffer cannot carry either grows the buffer or is
/// refused, never reported and then missed.
fn raise(profile: Profile) {
	let mut config = config(profile, SIZE);
	config.rate_control = RateControl::Capped(nz(500_000));
	let mut encoder = Encoder::open(&config).unwrap();
	let mut next = 0;
	for rate in [1_000_000, 2_000_000] {
		let before = encoder.applied();
		match encoder.set_bitrate(nz(rate)) {
			Ok(()) => assert_eq!(encoder.applied().bitrate, nz(rate)),
			Err(error) => {
				eprintln!("{rate}: {error}");
				assert!(matches!(error, Error::Unsupported(_)), "{error}");
				assert_eq!(encoder.applied(), before);
			}
		}
		hold(&mut encoder, next);
		next += SPAN;
	}
	assert!(encoder.applied().bitrate >= nz(1_000_000));
}

/// A device on each GPU, so that the preferred one does not hide the others.
fn devices() -> Vec<(String, ID3D11Device)> {
	// SAFETY: takes no pointers.
	let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.unwrap();
	let mut devices = Vec::new();
	for index in 0.. {
		// SAFETY: the factory is live.
		let adapter = match unsafe { factory.EnumAdapters1(index) } {
			Ok(adapter) => adapter,
			Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
			Err(error) => panic!("{error}"),
		};
		// SAFETY: the adapter is live.
		let desc = unsafe { adapter.GetDesc1() }.unwrap();
		if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
			continue;
		}
		let mut device = None;
		// SAFETY: the adapter and out pointer live through the call.
		unsafe {
			D3D11CreateDevice(
				&adapter,
				D3D_DRIVER_TYPE_UNKNOWN,
				HMODULE::default(),
				D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
				None,
				D3D11_SDK_VERSION,
				Some(&mut device),
				None,
				None,
			)
		}
		.unwrap();
		let name = String::from_utf16_lossy(&desc.Description);
		devices.push((name.trim_end_matches('\0').to_owned(), device.unwrap()));
	}
	assert!(!devices.is_empty(), "no GPU");
	devices
}

fn upload(device: &ID3D11Device, (width, height): (u32, u32), nv12: &[u8]) -> Texture {
	assert_eq!(nv12.len(), (width * height * 3 / 2) as usize);
	let desc = D3D11_TEXTURE2D_DESC {
		Width: width,
		Height: height,
		MipLevels: 1,
		ArraySize: 1,
		Format: DXGI_FORMAT_NV12,
		SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
		Usage: D3D11_USAGE_DEFAULT,
		BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_VIDEO_ENCODER.0) as u32,
		..Default::default()
	};
	let data = D3D11_SUBRESOURCE_DATA {
		pSysMem: nv12.as_ptr().cast(),
		SysMemPitch: width,
		SysMemSlicePitch: 0,
	};
	let mut texture = None;
	// SAFETY: `data` covers both planes at this pitch, and all pointers live through the call.
	unsafe { device.CreateTexture2D(&desc, Some(&data), Some(&mut texture)) }.unwrap();
	Texture::new(texture.unwrap()).unwrap()
}

/// Every GPU survives pictures far larger than the bitrate, whether it opened at
/// that bitrate or was cut to it.
fn noisy(profile: Profile, bitrate: u32) {
	const COUNT: u32 = 30;
	let size = (640, 480);
	for (name, device) in devices() {
		for opened in [bitrate, 4_000_000] {
			let mut config = config(profile, size);
			config.rate_control = RateControl::Capped(nz(opened));
			let mut encoder = Encoder::open_d3d11(&config, &device).unwrap_or_else(|error| panic!("{name}: {error}"));
			match encoder.set_bitrate(nz(bitrate)) {
				Ok(()) => assert_eq!(encoder.applied().bitrate, nz(bitrate)),
				// Intel's H.264 MFT cannot, and has to go on as it was.
				Err(error) => assert!(matches!(error, Error::Unsupported(_)), "{name}: {error}"),
			}
			eprintln!("{name}: {:?}", encoder.applied());
			let mut encoded = Vec::new();
			for index in 0..COUNT {
				let texture = upload(&device, size, &busy(size, index));
				let units = encoder.encode_texture(&texture, stamp(index), false);
				encoded.extend(units.unwrap_or_else(|error| panic!("{name} from {opened}, picture {index}: {error}")));
			}
			encoded.extend(encoder.flush().unwrap());
			let decoded = decode(&mut Decoder::open(profile.codec()).unwrap(), &encoded);
			assert_eq!(
				decoded.iter().map(|frame| frame.timestamp).collect::<Vec<_>>(),
				(0..COUNT).map(stamp).collect::<Vec<_>>()
			);
			for (frame, index) in decoded.iter().zip(0..) {
				assert_eq!((frame.texture.width().get(), frame.texture.height().get()), size);
				let psnr = psnr(&busy(size, index), &frame.texture.to_nv12().unwrap());
				assert!(psnr > 12.0, "{name} from {opened}, picture {index}: {psnr:.1} dB");
			}
		}
	}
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

/// Two 1080i MBAFF pictures of a dark top field and a bright bottom field in
/// their left half, from `moq-dev/moq`. The first carries the parameter sets.
const INTERLACED: &[u8] = include_bytes!("data/1080i.h264");

/// Marks follow each picture as one session switches between scan types. The MFT
/// leaves the first picture after an SPS unmarked, which is not asserted.
fn interlaced() {
	const DELIMITER: [u8; 5] = [0, 0, 0, 1, 9];
	let second = INTERLACED.windows(5).rposition(|bytes| bytes == DELIMITER).unwrap();
	let (first, second) = INTERLACED.split_at(second);
	assert!(first.starts_with(&DELIMITER));

	let size = (1920, 1080);
	let progressive = encode(&config(Profile::H264High, size), size, 3, &[]);
	let mut units: Vec<&[u8]> = progressive.iter().map(|unit| &unit.data[..]).collect();
	units.extend([first, second, first, second]);
	units.extend(progressive.iter().map(|unit| &unit.data[..]));

	let mut decoder = Decoder::open(Codec::H264).unwrap();
	let mut decoded = Vec::new();
	for (index, unit) in units.iter().enumerate() {
		decoded.extend(decoder.decode(unit, stamp(index as u32)).unwrap());
	}
	decoded.extend(decoder.flush().unwrap());
	assert_eq!(decoded.len(), 10);
	check(&decoded[..3], size, 0..3);
	assert!(decoded[4].interlaced && decoded[6].interlaced);
	assert!(decoded[7..].iter().all(|frame| !frame.interlaced));
	for (frame, index) in decoded[3..7].iter().zip(3..) {
		assert_eq!(frame.timestamp, stamp(index));
		assert_eq!((frame.texture.width().get(), frame.texture.height().get()), size);
		let luma = frame.texture.to_nv12().unwrap();
		for (y, row) in luma.chunks(1920).take(1080).enumerate() {
			assert_eq!(row[0] > 128, y % 2 == 1, "picture {index} row {y}: {}", row[0]);
		}
	}
}

/// Two 128x32 H.265 fields, which the MFT would return as unmarked pictures.
fn separate_fields() {
	let fields = include_bytes!("data/fields_128x32.h265");
	let mut decoder = Decoder::open(Codec::H265).unwrap();
	assert!(matches!(decoder.decode(fields, 0), Err(Error::Unsupported(_))));
	assert!(matches!(decoder.decode(fields, 1), Err(Error::Ended)));
	assert!(matches!(decoder.flush(), Err(Error::Ended)));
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
	h264_interlaced: interlaced();
	h265_separate_fields: separate_fields();
	h264_retune_capped: retune(Profile::H264High, RateControl::Capped);
	h264_retune_constant: retune(Profile::H264High, RateControl::Constant);
	h265_retune_capped: retune(Profile::H265Main, RateControl::Capped);
	h265_retune_constant: retune(Profile::H265Main, RateControl::Constant);
	h264_raise: raise(Profile::H264High);
	h265_raise: raise(Profile::H265Main);
	h264_noisy_low_bitrate: noisy(Profile::H264High, 100_000);
	h265_noisy_low_bitrate: noisy(Profile::H265Main, 200_000);
	h264_garbage: garbage(Codec::H264);
	h265_garbage: garbage(Codec::H265);
}
