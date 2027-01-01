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
	let rate = FrameRate::new(nz(30), nz(1));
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
fn stamp(index: u32) -> u64 {
	// Past what the sample times an MFT echoes can hold.
	(1 << 63) + u64::from(index) * 7_777
}

/// Where an encoder runs and what it reads.
struct Gpu {
	name: String,
	/// Reads textures on this device, or without one, memory on the preferred GPU.
	device: Option<ID3D11Device>,
}

impl Gpu {
	/// The preferred GPU through [`Encoder::open`].
	fn preferred() -> Self {
		Self {
			name: "preferred GPU, from memory".to_owned(),
			device: None,
		}
	}

	fn open(&self, config: &Config) -> Encoder {
		match &self.device {
			Some(device) => Encoder::open_d3d11(config, device),
			None => Encoder::open(config),
		}
		.unwrap_or_else(|error| panic!("{}: {error}", self.name))
	}

	fn submit(
		&self,
		encoder: &mut Encoder,
		size: (u32, u32),
		data: &[u8],
		timestamp: u64,
		keyframe: bool,
	) -> Result<Vec<EncodedFrame>, Error> {
		match &self.device {
			Some(device) => encoder.encode_texture(&upload(device, size, data), timestamp, keyframe),
			None => encoder.encode(frame(size, data), timestamp, keyframe),
		}
	}

	/// Submit a picture that has to be accepted.
	fn feed(
		&self,
		encoder: &mut Encoder,
		size: (u32, u32),
		data: &[u8],
		index: u32,
		keyframe: bool,
	) -> Vec<EncodedFrame> {
		self.submit(encoder, size, data, stamp(index), keyframe)
			.unwrap_or_else(|error| panic!("{}, picture {index}: {error}", self.name))
	}

	fn flush(&self, encoder: &mut Encoder) -> Vec<EncodedFrame> {
		encoder.flush().unwrap_or_else(|error| panic!("{}: {error}", self.name))
	}

	fn encode(&self, config: &Config, size: (u32, u32), count: u32, keyframes: &[u32]) -> Vec<EncodedFrame> {
		let mut encoder = self.open(config);
		let mut encoded = Vec::new();
		for index in 0..count {
			let data = picture(size, index);
			encoded.extend(self.feed(&mut encoder, size, &data, index, keyframes.contains(&index)));
		}
		encoded.extend(self.flush(&mut encoder));
		encoded
	}
}

fn decode(name: &str, decoder: &mut Decoder, encoded: &[EncodedFrame]) -> Vec<DecodedFrame> {
	let mut decoded = Vec::new();
	for unit in encoded {
		let frames = decoder.decode(&unit.payload, unit.timestamp);
		decoded.extend(frames.unwrap_or_else(|error| panic!("{name}, decoding {}: {error}", unit.timestamp)));
	}
	decoded.extend(
		decoder
			.flush()
			.unwrap_or_else(|error| panic!("{name}, decoding: {error}")),
	);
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
fn check(name: &str, decoded: &[DecodedFrame], size: (u32, u32), indices: impl Iterator<Item = u32>) {
	let indices: Vec<u32> = indices.collect();
	let stamps: Vec<u64> = decoded.iter().map(|frame| frame.timestamp).collect();
	let expected: Vec<u64> = indices.iter().map(|&index| stamp(index)).collect();
	assert_eq!(stamps, expected, "{name}");
	for (frame, index) in decoded.iter().zip(indices) {
		let decoded = (frame.texture.width().get(), frame.texture.height().get());
		assert_eq!(decoded, size, "{name}, picture {index}");
		assert!(!frame.interlaced, "{name}, picture {index}");
		let (source, output) = (picture(size, index), frame.texture.to_nv12().unwrap());
		let split = (size.0 * size.1) as usize;
		for (plane, range) in [("luma", 0..split), ("chroma", split..source.len())] {
			let psnr = psnr(&source[range.clone()], &output[range]);
			assert!(psnr > 30.0, "{name}, picture {index} {plane}: {psnr:.1} dB");
		}
	}
}

fn round_trip(profile: Profile) {
	for gpu in inputs() {
		let name = &gpu.name;
		let encoded = gpu.encode(&config(profile, SIZE), SIZE, 30, &[12]);
		assert_eq!(
			encoded.iter().map(|unit| unit.timestamp).collect::<Vec<_>>(),
			(0..30).map(stamp).collect::<Vec<_>>(),
			"{name}"
		);
		for (index, unit) in encoded.iter().enumerate() {
			assert_eq!(unit.keyframe, index == 0 || index == 12, "{name}, picture {index}");
		}
		let decoded = decode(name, &mut Decoder::open(profile.codec()).unwrap(), &encoded);
		check(name, &decoded, SIZE, 0..30);
	}
}

/// Decode on the GPU, re-encode the textures, and decode again.
fn transcode(profile: Profile) {
	let gpu = Gpu::preferred();
	let name = &gpu.name;
	let encoded = gpu.encode(&config(profile, SIZE), SIZE, 10, &[]);
	let mut decoder = Decoder::open(profile.codec()).unwrap();
	let mut encoder = Encoder::open_d3d11(&config(profile, SIZE), decoder.device()).unwrap();
	let decoded = decode(name, &mut decoder, &encoded);
	let mut again = Vec::new();
	for frame in &decoded {
		again.extend(encoder.encode_texture(&frame.texture, frame.timestamp, false).unwrap());
	}
	again.extend(encoder.flush().unwrap());
	let label = "transcoded on the decoder's device";
	check(label, &decode(label, &mut decoder, &again), SIZE, 0..10);

	let foreign = decode(name, &mut Decoder::open(profile.codec()).unwrap(), &encoded);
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
	for gpu in inputs() {
		let name = &gpu.name;
		let mut encoder = gpu.open(&config(profile, SIZE));
		assert!(gpu.flush(&mut encoder).is_empty(), "{name}: nothing was submitted");
		let mut decoder = Decoder::open(profile.codec()).unwrap();
		for start in [0, 5] {
			let mut encoded = Vec::new();
			for index in start..start + 5 {
				encoded.extend(gpu.feed(&mut encoder, SIZE, &picture(SIZE, index), index, false));
			}
			encoded.extend(gpu.flush(&mut encoder));
			assert!(encoded[0].keyframe, "{name}: stream {start} starts without a keyframe");
			check(name, &decode(name, &mut decoder, &encoded), SIZE, start..start + 5);
		}

		let larger = (1280, 720);
		let mut encoded = gpu.encode(&config(profile, SIZE), SIZE, 5, &[]);
		encoded.extend(gpu.encode(&config(profile, larger), larger, 5, &[]));
		let decoded = decode(name, &mut decoder, &encoded);
		assert_eq!(decoded.len(), 10, "{name}");
		check(name, &decoded[..5], SIZE, 0..5);
		check(name, &decoded[5..], larger, 0..5);
	}
}

fn settings(profile: Profile) {
	let mut config = config(profile, SIZE);
	config.rate_control = RateControl::Constant(nz(1_000_000));
	config.gop = Some(nz(4));
	(config.min_qp, config.max_qp) = (Some(20), Some(40));
	for gpu in inputs() {
		let name = &gpu.name;
		let mut encoder = gpu.open(&config);
		let applied = encoder.applied();
		eprintln!("{name}, {profile:?}: {applied:?}");
		assert_eq!((applied.mode, applied.bitrate), (Mode::Cbr, nz(1_000_000)), "{name}");
		assert!(
			[None, Some(20)].contains(&applied.min_qp) && [None, Some(40)].contains(&applied.max_qp),
			"{name}: {applied:?}"
		);

		// A refused picture leaves the session usable.
		let small = (320, 180);
		let refused = gpu.submit(&mut encoder, small, &picture(small, 0), 0, false);
		assert!(matches!(refused, Err(Error::Invalid(_))), "{name}: {:?}", refused.err());
		let mut encoded = Vec::new();
		for index in 0..12 {
			encoded.extend(gpu.feed(&mut encoder, SIZE, &picture(SIZE, index), index, false));
		}
		encoded.extend(gpu.flush(&mut encoder));
		for (index, unit) in encoded.iter().enumerate() {
			assert_eq!(unit.keyframe, index % 4 == 0, "{name}, picture {index}");
		}
		let decoded = decode(name, &mut Decoder::open(profile.codec()).unwrap(), &encoded);
		check(name, &decoded, SIZE, 0..12);
	}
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
fn hold(gpu: &Gpu, encoder: &mut Encoder, start: u32) -> Vec<EncodedFrame> {
	let mut encoded = Vec::new();
	for index in start..start + SPAN {
		encoded.extend(gpu.feed(encoder, SIZE, &busy(SIZE, index), index, false));
	}
	let (name, applied) = (&gpu.name, encoder.applied());
	let settled = &encoded[30..];
	let bits = settled.iter().map(|unit| unit.payload.len() * 8).sum::<usize>();
	let measured = bits as f64 * 30.0 / settled.len() as f64;
	eprintln!("{name}, {applied:?}: measured {measured:.0}");
	let ratio = measured / f64::from(applied.bitrate.get());
	assert!(
		(0.7..1.3).contains(&ratio),
		"{name}, {applied:?}: measured {measured:.0}"
	);
	encoded
}

/// Change the bitrate, or have the MFT refuse and keep the one it had. Any other
/// error fails the test. Returns whether it took the change.
fn change(gpu: &Gpu, encoder: &mut Encoder, rate: u32) -> bool {
	let (name, before) = (&gpu.name, encoder.applied());
	match encoder.set_bitrate(nz(rate)) {
		Ok(()) => {
			let applied = encoder.applied();
			assert_eq!((applied.mode, applied.bitrate), (before.mode, nz(rate)), "{name}");
			true
		}
		Err(error) => {
			eprintln!("{name}, {rate}: {error}");
			assert!(matches!(error, Error::Unsupported(_)), "{name}, {rate}: {error}");
			assert_eq!(encoder.applied(), before, "{name}, {rate}");
			false
		}
	}
}

/// The bitrate follows each change without a keyframe, or stays if the MFT refuses
/// it. Only an H.265 driver told to move its peak may insert one, right at the change.
fn retune(profile: Profile, rate_control: fn(NonZeroU32) -> RateControl) {
	let mut config = config(profile, SIZE);
	config.rate_control = rate_control(nz(1_600_000));
	config.gop = Some(nz(10_000));
	for gpu in gpus() {
		let name = &gpu.name;
		let mut encoder = gpu.open(&config);
		let opened = encoder.applied();
		let mut encoded = Vec::new();
		let mut changed = Vec::new();
		for (span, rate) in (0..).zip([1_600_000, 800_000, 2_000_000, 1_000_000]) {
			let before = encoder.applied();
			let accepted = change(&gpu, &mut encoder, rate);
			// Repeating a change is harmless.
			assert_eq!(change(&gpu, &mut encoder, rate), accepted, "{name}, {rate}");
			let applied = encoder.applied();
			if accepted {
				// Three frames at 30 per second, or as opened if the MFT cannot change it.
				let scaled = opened.buffer.map(|_| nz(rate / 80));
				assert!([opened.buffer, scaled].contains(&applied.buffer), "{name}: {applied:?}");
			}
			changed.push(applied != before);
			encoded.extend(hold(&gpu, &mut encoder, span * SPAN));
		}
		encoded.extend(gpu.flush(&mut encoder));
		assert_eq!(encoded.len(), 4 * SPAN as usize, "{name}");
		let may_insert = profile == Profile::H265Main && opened.mode == Mode::PeakConstrainedVbr;
		for (index, unit) in encoded.iter().enumerate() {
			let at_change = index % SPAN as usize == 0 && changed[index / SPAN as usize];
			let inserted = may_insert && at_change;
			assert!(unit.keyframe == (index == 0) || inserted, "{name}, picture {index}");
		}
	}
}

/// A raise the opening rate buffer cannot carry either grows the buffer or is
/// refused, never reported and then missed.
fn raise(profile: Profile) {
	let mut config = config(profile, SIZE);
	config.rate_control = RateControl::Capped(nz(500_000));
	for gpu in gpus() {
		let mut encoder = gpu.open(&config);
		let mut encoded = Vec::new();
		for (span, rate) in (0..).zip([1_000_000, 2_000_000]) {
			change(&gpu, &mut encoder, rate);
			encoded.extend(hold(&gpu, &mut encoder, span * SPAN));
		}
		encoded.extend(gpu.flush(&mut encoder));
		assert_eq!(encoded.len(), 2 * SPAN as usize, "{}", gpu.name);
	}
}

/// Every GPU reading textures.
fn gpus() -> Vec<Gpu> {
	let gpu = |(name, device)| Gpu {
		name,
		device: Some(device),
	};
	devices().into_iter().map(gpu).collect()
}

/// The preferred GPU reading memory, then every GPU reading textures.
fn inputs() -> impl Iterator<Item = Gpu> {
	std::iter::once(Gpu::preferred()).chain(gpus())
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
	for gpu in gpus() {
		for opened in [bitrate, 4_000_000] {
			let name = &format!("{} from {opened}", gpu.name);
			let mut config = config(profile, size);
			config.rate_control = RateControl::Capped(nz(opened));
			let mut encoder = gpu.open(&config);
			// Intel's H.264 MFT cannot, and has to go on as it was.
			change(&gpu, &mut encoder, bitrate);
			eprintln!("{name}: {:?}", encoder.applied());
			let mut encoded = Vec::new();
			for index in 0..COUNT {
				encoded.extend(gpu.feed(&mut encoder, size, &busy(size, index), index, false));
			}
			encoded.extend(gpu.flush(&mut encoder));
			let decoded = decode(name, &mut Decoder::open(profile.codec()).unwrap(), &encoded);
			assert_eq!(
				decoded.iter().map(|frame| frame.timestamp).collect::<Vec<_>>(),
				(0..COUNT).map(stamp).collect::<Vec<_>>(),
				"{name}"
			);
			for (frame, index) in decoded.iter().zip(0..) {
				let decoded = (frame.texture.width().get(), frame.texture.height().get());
				assert_eq!(decoded, size, "{name}, picture {index}");
				let psnr = psnr(&busy(size, index), &frame.texture.to_nv12().unwrap());
				assert!(psnr > 12.0, "{name}, picture {index}: {psnr:.1} dB");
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
	let progressive = Gpu::preferred().encode(&config(Profile::H264High, size), size, 3, &[]);
	let mut units: Vec<&[u8]> = progressive.iter().map(|unit| &unit.payload[..]).collect();
	units.extend([first, second, first, second]);
	units.extend(progressive.iter().map(|unit| &unit.payload[..]));

	let mut decoder = Decoder::open(Codec::H264).unwrap();
	let mut decoded = Vec::new();
	for (index, unit) in units.iter().enumerate() {
		decoded.extend(decoder.decode(unit, stamp(index as u32)).unwrap());
	}
	decoded.extend(decoder.flush().unwrap());
	assert_eq!(decoded.len(), 10);
	check("interlaced", &decoded[..3], size, 0..3);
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
