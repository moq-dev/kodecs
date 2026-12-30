use super::*;
use crate::{Codec, FrameRate};

const WIDTH: usize = 320;
const HEIGHT: usize = 240;
/// More than the reader has slots, so the round trip cannot rest on buffering.
const PICTURES: u64 = 12;

fn n(value: u32) -> NonZeroU32 {
	NonZeroU32::new(value).unwrap()
}

/// Luma of the left and right halves of picture `index`.
fn luma(index: u64) -> (u8, u8) {
	(60 + 8 * index as u8, 200 - 8 * index as u8)
}

/// A picture with padded planes, whose padding would show up as shear.
fn encode(encoder: &mut Encoder, index: u64) {
	let (stride, chroma) = (WIDTH + 32, WIDTH / 2 + 16);
	let (left, right) = luma(index);
	let mut y = vec![0; stride * HEIGHT];
	for row in y.chunks_exact_mut(stride) {
		row[..WIDTH / 2].fill(left);
		row[WIDTH / 2..WIDTH].fill(right);
	}
	let mut u = vec![0; chroma * HEIGHT / 2];
	let mut v = u.clone();
	for row in 0..HEIGHT / 2 {
		u[row * chroma..][..WIDTH / 2].fill(100);
		v[row * chroma..][..WIDTH / 2].fill(150);
	}
	let frame = I420 {
		y: &y,
		u: &u,
		v: &v,
		stride_y: stride,
		stride_u: chroma,
		stride_v: chroma,
	};
	encoder.encode(timestamp(index), frame, index == 0).unwrap();
}

fn timestamp(index: u64) -> Timestamp {
	Timestamp::from_micros(1_000_000 + index * 40_000)
}

fn check(frame: &HardwareFrame, index: u64) {
	assert_eq!(frame.timestamp, timestamp(index));
	let picture = frame.read_i420().unwrap();
	assert_eq!(
		(picture.width.get() as usize, picture.height.get() as usize),
		(WIDTH, HEIGHT)
	);
	let near = |at: usize, want: u8| {
		let got = picture.data[at];
		assert!(got.abs_diff(want) < 16, "picture {index}: {got} at {at}, not {want}");
	};
	let (left, right) = luma(index);
	for row in [8, HEIGHT / 2, HEIGHT - 8] {
		near(row * WIDTH + WIDTH / 4, left);
		near(row * WIDTH + WIDTH * 3 / 4, right);
	}
	let plane = WIDTH * HEIGHT / 4;
	near(WIDTH * HEIGHT + plane / 2 + WIDTH / 4, 100);
	near(WIDTH * HEIGHT + plane + plane / 2 + WIDTH / 4, 150);
}

fn round_trip(codec: Codec) {
	let config = Config::new(
		codec,
		n(WIDTH as u32),
		n(HEIGHT as u32),
		FrameRate::new(n(25), n(1)),
		n(1_000_000),
	);
	let mut encoder = Encoder::new(config).unwrap();
	for index in 0..PICTURES {
		encode(&mut encoder, index);
	}
	encoder.finish().unwrap();
	let mut units = Vec::new();
	while let Some(unit) = encoder.receive().unwrap() {
		units.push(unit);
	}
	assert_eq!(units.len() as u64, PICTURES);
	assert!(units[0].keyframe);

	let mut decoder = Decoder::new(config).unwrap();
	let mut frames = 0;
	for unit in &units {
		decoder.decode(unit.timestamp, &unit.data).unwrap();
		while let Some(frame) = decoder.receive().unwrap() {
			check(&frame, frames);
			frames += 1;
		}
	}
	decoder.finish().unwrap();
	while let Some(frame) = decoder.receive().unwrap() {
		check(&frame, frames);
		frames += 1;
	}
	assert_eq!(frames, PICTURES);
}

#[test]
#[ignore = "requires an Android MediaCodec device"]
fn h264_round_trip() {
	round_trip(Codec::H264);
}

#[test]
#[ignore = "requires an Android MediaCodec device"]
fn h265_round_trip() {
	round_trip(Codec::H265);
}
