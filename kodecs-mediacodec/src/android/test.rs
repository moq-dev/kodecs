use std::ffi::{c_char, c_int};
use std::sync::Once;
use std::time::Instant;

use ndk_sys::{AHardwareBuffer_Desc, AHardwareBuffer_describe};

use super::*;
use crate::state::has_parameter_sets;
use crate::{Codec, FrameRate};

/// More than the reader has slots, so a round trip cannot rest on buffering.
const PICTURES: u64 = 12;
/// The picture a second keyframe is requested at.
const CUT: u64 = 7;

/// Starts the binder threads on which Android delivers finished codec work.
///
/// Every app process has them, but a bare test executable must start its own, or
/// each codec falls silent once its first buffers are full. The NDK exports the
/// call without declaring it, so it is looked up here.
fn start_binder_threads() {
	unsafe extern "C" {
		fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
		fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
	}
	const RTLD_NOW: c_int = 2;
	static START: Once = Once::new();
	START.call_once(|| {
		// SAFETY: both names are NUL-terminated, the library is never closed, and
		// `void ABinderProcess_startThreadPool(void)` has been in it since API 29.
		unsafe {
			let library = dlopen(c"libbinder_ndk.so".as_ptr(), RTLD_NOW);
			assert!(!library.is_null(), "libbinder_ndk.so is missing");
			let start = dlsym(library, c"ABinderProcess_startThreadPool".as_ptr());
			assert!(!start.is_null(), "ABinderProcess_startThreadPool is missing");
			std::mem::transmute::<*mut c_void, extern "C" fn()>(start)();
		}
	});
}

fn n(value: usize) -> NonZeroU32 {
	NonZeroU32::new(value as u32).unwrap()
}

fn config(codec: Codec, width: usize, height: usize, bitrate: usize) -> Config {
	start_binder_threads();
	let mut config = Config::new(codec, n(width), n(height), FrameRate::new(n(25), n(1)), n(bitrate));
	// Longer than any test, so the only keyframes are the ones asked for.
	config.keyframe_interval = Duration::from_secs(60);
	config
}

fn timestamp(index: u64) -> u64 {
	1_000_000 + index * 40_000
}

/// Luma of the left and right halves of picture `index`.
fn luma(index: u64) -> (u8, u8) {
	let step = 8 * (index % 16) as u8;
	(60 + step, 200 - step)
}

/// A picture with padded planes, whose padding would show up as shear.
fn encode(encoder: &mut Encoder, width: usize, height: usize, index: u64) {
	let (stride, chroma) = (width + 32, width / 2 + 16);
	let (left, right) = luma(index);
	let mut y = vec![0; stride * height];
	for row in y.chunks_exact_mut(stride) {
		row[..width / 2].fill(left);
		row[width / 2..width].fill(right);
	}
	let mut u = vec![0; chroma * height / 2];
	let mut v = u.clone();
	for row in 0..height / 2 {
		u[row * chroma..][..width / 2].fill(100);
		v[row * chroma..][..width / 2].fill(150);
	}
	let frame = I420 {
		y: &y,
		u: &u,
		v: &v,
		stride_y: stride,
		stride_u: chroma,
		stride_v: chroma,
	};
	encoder
		.encode(frame, timestamp(index), index == 0 || index == CUT)
		.unwrap();
}

/// Whether an Annex-B access unit holds an H.264 IDR or an H.265 IRAP slice.
fn random_access(unit: &[u8], codec: Codec) -> bool {
	unit.array_windows().any(|&[a, b, c, header]| {
		[a, b, c] == [0, 0, 1]
			&& match codec {
				Codec::H264 => header & 0x1f == 5,
				Codec::H265 => matches!((header >> 1) & 0x3f, 16..=23),
			}
	})
}

/// Encodes `pictures`, checking that `finish` leaves every one of them to receive.
fn encode_all(config: Config, pictures: u64) -> Vec<EncodedFrame> {
	let mut encoder = Encoder::new(config).unwrap();
	for index in 0..pictures {
		encode(
			&mut encoder,
			config.width.get() as usize,
			config.height.get() as usize,
			index,
		);
	}
	encoder.finish().unwrap();
	let units: Vec<_> = std::iter::from_fn(|| encoder.receive().unwrap()).collect();
	assert_eq!(units.len() as u64, pictures);
	for (index, unit) in (0..).zip(&units) {
		assert_eq!(unit.timestamp, timestamp(index));
		// A device may add keyframes of its own, as a Pixel 8a does while many encoders
		// share it, but the flag has to tell the truth.
		assert!(unit.keyframe || (index != 0 && index != CUT), "picture {index}");
		assert_eq!(
			random_access(&unit.payload, config.codec),
			unit.keyframe,
			"picture {index}"
		);
		assert_eq!(has_parameter_sets(config.codec, &unit.payload), unit.keyframe);
	}
	units
}

fn check(frame: &HardwareFrame, width: usize, height: usize, index: u64) {
	assert_eq!(frame.timestamp, timestamp(index));
	let picture = frame.read_i420().unwrap();
	assert_eq!(
		(picture.width.get() as usize, picture.height.get() as usize),
		(width, height)
	);
	let near = |at: usize, want: u8| {
		let got = picture.data[at];
		assert!(got.abs_diff(want) < 16, "picture {index}: {got} at {at}, not {want}");
	};
	let (left, right) = luma(index);
	for row in [8, height / 2, height - 8] {
		near(row * width + width / 4, left);
		near(row * width + width * 3 / 4, right);
	}
	// The first and last rows, which a misplaced chroma plane would displace.
	for (plane, want) in [(0, 100), (1, 150)] {
		let plane = width * height + plane * width * height / 4;
		for row in [0, height / 4, height / 2 - 1] {
			near(plane + row * width / 2 + width / 4, want);
		}
	}
}

fn round_trip(codec: Codec, width: usize, height: usize) {
	let config = config(codec, width, height, 2_000_000);
	let units = encode_all(config, PICTURES);
	let mut decoder = Decoder::new(config).unwrap();
	let mut frames = 0;
	for unit in &units {
		decoder.decode(&unit.payload, unit.timestamp).unwrap();
		while let Some(frame) = decoder.receive().unwrap() {
			check(&frame, width, height, frames);
			frames += 1;
		}
	}
	decoder.finish().unwrap();
	while let Some(frame) = decoder.receive().unwrap() {
		check(&frame, width, height, frames);
		frames += 1;
	}
	assert_eq!(frames, PICTURES);
}

/// Takes pictures into `held` until none is ready, or until they fill every slot.
fn hold(decoder: &mut Decoder, held: &mut Vec<HardwareFrame>) -> Result<(), Error> {
	while let Some(frame) = decoder.receive()? {
		held.push(frame);
	}
	Ok(())
}

/// Holds frames until the decoder has no slot left, then drops them to go on.
fn full(codec: Codec) {
	const PICTURES: u64 = 64;
	let (width, height) = (320, 240);
	let config = config(codec, width, height, 1_000_000);
	let start = Instant::now();
	let units = encode_all(config, PICTURES);
	let encoded = start.elapsed();

	let mut decoder = Decoder::new(config).unwrap();
	let mut held = Vec::new();
	let start = Instant::now();
	let mut frames = 0;
	let mut refused = Vec::new();
	let mut release = |held: &mut Vec<HardwareFrame>| {
		for frame in held.drain(..) {
			check(&frame, width, height, frames);
			frames += 1;
		}
	};
	for unit in &units {
		loop {
			let attempt = Instant::now();
			match decoder.decode(&unit.payload, unit.timestamp) {
				Ok(()) => break,
				Err(Error::Full) => {
					refused.push(attempt.elapsed());
					hold(&mut decoder, &mut held).unwrap();
					assert_eq!(held.len(), OUTPUT_SLOTS);
					release(&mut held);
				}
				Err(error) => panic!("{error}"),
			}
		}
		hold(&mut decoder, &mut held).unwrap();
	}
	assert!(!refused.is_empty(), "decode never ran out of slots");

	while let Err(error) = decoder.finish() {
		assert!(matches!(error, Error::Full), "{error}");
		hold(&mut decoder, &mut held).unwrap();
		release(&mut held);
	}
	while let Err(error) = hold(&mut decoder, &mut held) {
		assert!(matches!(error, Error::Full), "{error}");
		assert_eq!(held.len(), OUTPUT_SLOTS);
		release(&mut held);
	}
	release(&mut held);
	let decoded = start.elapsed();
	assert_eq!(frames, PICTURES);
	refused.sort_unstable();
	eprintln!(
		"{codec:?} frames={frames} encode_us={} decode_us={} full={} median_full_us={} total_full_us={}",
		encoded.as_micros(),
		decoded.as_micros(),
		refused.len(),
		refused[refused.len() / 2].as_micros(),
		refused.iter().sum::<Duration>().as_micros(),
	);
}

/// Ends a stream whose last pictures the caller still holds in every slot.
fn full_at_the_end(codec: Codec) {
	let (width, height) = (320, 240);
	let config = config(codec, width, height, 1_000_000);
	let units = encode_all(config, OUTPUT_SLOTS as u64);

	let mut decoder = Decoder::new(config).unwrap();
	let mut held = Vec::new();
	for unit in &units {
		decoder.decode(&unit.payload, unit.timestamp).unwrap();
		hold(&mut decoder, &mut held).unwrap();
	}
	// The codec may still take a while over its last pictures, but no longer than
	// one is given to arrive.
	decoder.finish().unwrap();
	let mut stall = Stall::new(IMAGE_LIMIT);
	while let Err(error) = hold(&mut decoder, &mut held) {
		assert!(matches!(error, Error::Full), "{error}");
		assert!(!stall.stuck(), "the end of the stream waits for a slot");
		stall.waited(DRAIN_POLL, Drained::Nothing);
	}
	assert_eq!(held.len(), OUTPUT_SLOTS);
	for (index, frame) in (0..).zip(&held) {
		check(frame, width, height, index);
	}
}

/// Reads frames through their `AHardwareBuffer`s, on another thread and after the
/// decoder is gone.
fn hardware_buffers(codec: Codec) {
	const PICTURES: u64 = 6;
	let (width, height) = (320, 240);
	let config = config(codec, width, height, 1_000_000);
	let units = encode_all(config, PICTURES);

	let mut decoder = Decoder::new(config).unwrap();
	let mut held = Vec::new();
	for unit in &units {
		decoder.decode(&unit.payload, unit.timestamp).unwrap();
		hold(&mut decoder, &mut held).unwrap();
	}
	decoder.finish().unwrap();
	hold(&mut decoder, &mut held).unwrap();
	drop(decoder);
	assert_eq!(held.len() as u64, PICTURES);

	std::thread::spawn(move || {
		let mut buffers = std::collections::HashSet::new();
		for (index, frame) in (0..).zip(&held) {
			assert!(buffers.insert(frame.as_ptr()), "two held frames share a buffer");
			let mut desc = std::mem::MaybeUninit::<AHardwareBuffer_Desc>::uninit();
			// SAFETY: `frame` keeps the buffer alive, and the call fills in `desc`.
			let desc = unsafe {
				AHardwareBuffer_describe(frame.as_ptr().as_ptr().cast(), desc.as_mut_ptr());
				desc.assume_init()
			};
			assert!(desc.width >= frame.left + frame.width.get(), "{desc:?}");
			assert!(desc.height >= frame.top + frame.height.get(), "{desc:?}");
			assert_eq!(desc.usage & ffi::USAGE, ffi::USAGE, "{desc:?}");
			check(frame, width, height, index);
		}
	})
	.join()
	.unwrap();
}

/// Raises the bitrate of faint noise, which can use every bit of it, and lowers it again.
fn set_bitrate(codec: Codec) {
	const PHASE: usize = 50;
	let (low, high) = (500_000, 4_000_000);
	let (width, height) = (640, 480);
	let config = config(codec, width, height, low);
	let mut encoder = Encoder::new(config).unwrap();
	let mut seed = 1u32;
	let mut picture = vec![0; width * height * 3 / 2];
	let mut sizes = Vec::new();
	for index in 0..3 * PHASE {
		match index / PHASE {
			phase if index % PHASE != 0 || phase == 0 => {}
			1 => encoder.set_bitrate(n(high)).unwrap(),
			_ => encoder.set_bitrate(n(low)).unwrap(),
		}
		for sample in &mut picture {
			seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
			*sample = 120 + (seed >> 28) as u8;
		}
		let (y, chroma) = picture.split_at(width * height);
		let (u, v) = chroma.split_at(chroma.len() / 2);
		let frame = I420::packed(config.width, config.height, y, u, v).unwrap();
		encoder.encode(frame, timestamp(index as u64), false).unwrap();
		sizes.extend(std::iter::from_fn(|| encoder.receive().unwrap()).map(|unit| unit.payload.len()));
	}
	encoder.finish().unwrap();
	sizes.extend(std::iter::from_fn(|| encoder.receive().unwrap()).map(|unit| unit.payload.len()));
	assert_eq!(sizes.len(), 3 * PHASE);

	// The second half of each phase, once rate control has settled.
	let settled: Vec<usize> = sizes
		.as_chunks::<PHASE>()
		.0
		.iter()
		.map(|phase| phase[PHASE / 2..].iter().sum())
		.collect();
	eprintln!("{codec:?} settled bytes at {low}, {high}, {low} bit/s: {settled:?}");
	assert!(settled[1] > 2 * settled[0], "{settled:?}");
	assert!(settled[1] > 2 * settled[2], "{settled:?}");
}

#[test]
#[ignore = "requires an Android MediaCodec device"]
fn h264_round_trip() {
	round_trip(Codec::H264, 1280, 720);
}

#[test]
#[ignore = "requires an Android MediaCodec device"]
fn h264_round_trip_1080p() {
	round_trip(Codec::H264, 1920, 1080);
}

#[test]
#[ignore = "requires an Android MediaCodec device"]
fn h264_round_trip_unaligned() {
	round_trip(Codec::H264, 326, 246);
}

#[test]
#[ignore = "requires an Android MediaCodec device"]
fn h264_full() {
	full(Codec::H264);
}

#[test]
#[ignore = "requires an Android MediaCodec device"]
fn h264_full_at_the_end() {
	full_at_the_end(Codec::H264);
}

#[test]
#[ignore = "requires an Android MediaCodec device"]
fn h264_hardware_buffers() {
	hardware_buffers(Codec::H264);
}

#[test]
#[ignore = "requires an Android MediaCodec device"]
fn h264_set_bitrate() {
	set_bitrate(Codec::H264);
}

#[test]
#[ignore = "requires an Android MediaCodec device"]
fn h265_round_trip() {
	round_trip(Codec::H265, 1280, 720);
}

#[test]
#[ignore = "requires an Android MediaCodec device"]
fn h265_round_trip_1080p() {
	round_trip(Codec::H265, 1920, 1080);
}

#[test]
#[ignore = "requires an Android MediaCodec device"]
fn h265_round_trip_unaligned() {
	round_trip(Codec::H265, 326, 246);
}

#[test]
#[ignore = "requires an Android MediaCodec device"]
fn h265_full() {
	full(Codec::H265);
}

#[test]
#[ignore = "requires an Android MediaCodec device"]
fn h265_full_at_the_end() {
	full_at_the_end(Codec::H265);
}

#[test]
#[ignore = "requires an Android MediaCodec device"]
fn h265_hardware_buffers() {
	hardware_buffers(Codec::H265);
}

#[test]
#[ignore = "requires an Android MediaCodec device"]
fn h265_set_bitrate() {
	set_bitrate(Codec::H265);
}
