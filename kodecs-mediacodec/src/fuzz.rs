//! Test support, enabled by the `fuzz` feature: the fuzz target body and its seeds.
//!
//! `mediacodec` covers what a device tells the crate, on every host. The body lives here rather
//! than in `fuzz/fuzz_targets/` so the tests replay it on stable, and so it can reach
//! crate-private state. It tracks the crate's internals, so it can change in any release. See
//! `fuzz/README.md` for the workflow.

use std::mem::MaybeUninit;

use bytes::Bytes;

use crate::Codec;
use crate::encode::I420;
use crate::picture::{self, Layout, Plane};
use crate::state::{EncoderState, TimestampQueue, Unit, has_parameter_sets, visit};

/// Exercise the same upload as the Android encoder on a chosen device stride.
pub fn upload(
	buffer: &mut [MaybeUninit<u8>],
	frame: I420<'_>,
	width: usize,
	height: usize,
	stride: usize,
) -> Result<usize, crate::Error> {
	let layout = Layout::new(stride.try_into().ok(), height.try_into().ok(), width, height)?;
	picture::fill_nv12(buffer, frame, width, height, layout)
}

/// One fuzz target body: it returns whether the input was accepted.
pub type Target = fn(&[u8]) -> bool;

/// Every target, keyed by the name of its `fuzz_targets/<name>.rs` shim.
pub const TARGETS: &[(&str, Target)] = &[("mediacodec", mediacodec)];

/// An input to start fuzzing `target` from.
#[derive(Debug)]
#[non_exhaustive]
pub struct Seed {
	/// The target's name in [`TARGETS`].
	pub target: &'static str,
	/// The input.
	pub data: Vec<u8>,
}

/// Takes values off an input, and zeros once it is spent.
struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
	fn byte(&mut self) -> u8 {
		self.0.split_off_first().copied().unwrap_or(0)
	}

	/// A small value, or now and then any at all.
	fn int(&mut self) -> i32 {
		match self.byte() {
			255 => i32::from_le_bytes([(); 4].map(|()| self.byte())),
			value => i32::from(value) - 8,
		}
	}

	fn bytes(&mut self, len: usize) -> &'a [u8] {
		self.0.split_off(..len.min(self.0.len())).unwrap_or_default()
	}
}

/// Runs one input.
pub fn mediacodec(data: &[u8]) -> bool {
	let mut input = Input(data);
	match input.byte() % 4 {
		0 => encoder_input(&mut input),
		1 => decoder_output(&mut input),
		2 => timestamps(&mut input),
		_ => access_units(&mut input),
	}
}

/// Lays a picture out as a device asks, and reads it back.
fn encoder_input(input: &mut Input<'_>) -> bool {
	let [width, height] = [(); 2].map(|()| 2 + 2 * usize::from(input.byte() % 16));
	let Ok(layout) = Layout::new(Some(input.int()), Some(input.int()), width, height) else {
		return false;
	};
	let mut buffer = vec![MaybeUninit::uninit(); usize::from(input.byte()) * 64];
	let picture: Vec<u8> = (0..width * height * 3 / 2)
		.map(|at| input.byte().wrapping_add(at as u8))
		.collect();
	let (y, chroma) = picture.split_at(width * height);
	let (u, v) = chroma.split_at(width * height / 4);
	let frame = I420 {
		y,
		u,
		v,
		stride_y: width,
		stride_u: width / 2,
		stride_v: width / 2,
	};
	let Ok(len) = picture::fill_nv12(&mut buffer, frame, width, height, layout) else {
		return false;
	};
	// SAFETY: `fill_nv12` says it wrote every one of these, which Miri checks.
	let filled: Vec<u8> = buffer[..len].iter().map(|byte| unsafe { byte.assume_init() }).collect();

	let (stride, rows) = (layout.stride(), layout.rows());
	let chroma = &filled[stride * rows..];
	let plane = |data, pixel| Plane {
		data,
		row: stride,
		pixel,
	};
	let planes = [plane(&filled[..], 1), plane(chroma, 2), plane(&chroma[1..], 2)];
	let window = picture::visible(width as i32, height as i32, (0, 0, 0, 0)).unwrap();
	assert_eq!(picture::read_i420(planes, window).unwrap(), picture);
	true
}

/// Reads an image whose size, crop, and planes are the device's.
fn decoder_output(input: &mut Input<'_>) -> bool {
	let (width, height) = (input.int(), input.int());
	let crop = (input.int(), input.int(), input.int(), input.int());
	let Ok(window) = picture::visible(width, height, crop) else {
		return false;
	};
	let [left, top, columns, rows] = [window.left, window.top, window.width, window.height].map(i64::from);
	assert!(left + columns <= width.into() && top + rows <= height.into());
	assert!([left, top, columns, rows].iter().all(|value| value % 2 == 0) && columns > 0 && rows > 0);

	let strides = [(); 3].map(|()| [(); 2].map(|()| usize::from(input.byte())));
	let data = input.0;
	let planes = strides.map(|[row, pixel]| Plane { data, row, pixel });
	let Ok(picture) = picture::read_i420(planes, window) else {
		return false;
	};
	let mut picture = picture.into_iter();
	for (plane, shift) in planes.into_iter().zip([1, 2, 2]) {
		let [left, top, columns, rows] = [left, top, columns, rows].map(|value| value as usize / shift);
		for row in top..top + rows {
			for column in left..left + columns {
				assert_eq!(picture.next(), Some(data[row * plane.row + column * plane.pixel]));
			}
		}
	}
	assert_eq!(picture.next(), None);
	true
}

/// Pairs outputs in any order, with any drops, with the frames they came from. It accepts an input
/// that pairs one.
fn timestamps(input: &mut Input<'_>) -> bool {
	let mut queue = TimestampQueue::default();
	let (mut fed, mut paired) = (0, false);
	let (mut last, mut newest) = (0, 0);
	while !input.0.is_empty() {
		let back = i64::from(input.byte());
		if back < 128 {
			queue.push(fed, 1 + fed as u64);
			fed += 1;
			continue;
		}
		let sample = fed - (back - 128);
		let pending = queue.contains(sample);
		let timestamp = queue.take(sample);
		paired |= pending;
		if pending {
			assert_eq!(timestamp, 1 + sample as u64);
			assert!(!queue.contains(sample));
		} else {
			// The last again, or a later frame's, but never one of a frame passed over.
			assert!(timestamp == last || timestamp > newest);
		}
		assert!(timestamp <= fed as u64);
		last = timestamp;
		newest = newest.max(timestamp);
		assert!(queue.len() <= TimestampQueue::LIMIT);
	}
	paired
}

/// Feeds config buffers, keyframes, and other pictures to the encoder's output side. It accepts an
/// input with a keyframe that needs the cached parameter sets.
fn access_units(input: &mut Input<'_>) -> bool {
	let codec = if input.byte().is_multiple_of(2) {
		Codec::H264
	} else {
		Codec::H265
	};
	let mut state = EncoderState::new(codec);
	let mut completed = false;
	while !input.0.is_empty() {
		let (kind, len) = (input.byte() % 3, input.byte());
		let unit = input.bytes(len.into());
		if kind == 0 {
			state.add_parameter_sets(unit).unwrap();
			continue;
		}
		let keyframe = kind == 1;
		let Ok(frame) = state.output(0, keyframe, Bytes::copy_from_slice(unit)) else {
			assert!(keyframe);
			continue;
		};
		if !keyframe {
			assert_eq!(frame.payload, unit);
			continue;
		}
		assert!(has_parameter_sets(codec, &frame.payload));
		// The encoder may move sets around other NALs, but those must stay in order.
		let mut original = Vec::new();
		visit(codec, unit, |kind, nal, _| {
			if !matches!(kind, Unit::Set(_)) {
				original.push(nal);
			}
		})
		.unwrap();
		let mut original = original.into_iter();
		let mut sets = std::collections::HashSet::new();
		let mut last = 0;
		visit(codec, &frame.payload, |kind, nal, _| match kind {
			Unit::Set(index) => {
				assert!(index >= last);
				assert!(sets.insert(nal));
				last = index;
			}
			_ => assert_eq!(original.next(), Some(nal)),
		})
		.unwrap();
		assert!(original.next().is_none());
		completed |= !has_parameter_sets(codec, unit);
	}
	completed
}

/// A valid input for each part of the target, and for both codecs' access units.
pub fn seeds() -> Vec<Seed> {
	// An 8x8 picture in rows of 16 bytes and 16 rows of luma, in 384 bytes.
	let mut layout = vec![0, 3, 3, 24, 24, 6];
	layout.extend(0..96);
	// The middle 12x12 of a 16x16 image, with interleaved chroma.
	let mut image = vec![1, 24, 24, 10, 10, 22, 22, 16, 1, 16, 2, 16, 2];
	image.extend(0..=255);
	// Four frames, then their outputs: reordered, one missing, and one with an unknown time.
	let pairs = vec![2, 0, 0, 0, 0, 131, 132, 129, 255];
	let units = |codec: u8, sets: &[&[u8]], keyframe: &[u8], delta: &[u8]| {
		let mut data = vec![3, codec];
		let sets: Vec<u8> = sets.iter().flat_map(|set| [&[0, 0, 0, 1], *set].concat()).collect();
		for (kind, unit) in [(0, &sets[..]), (1, keyframe), (2, delta)] {
			data.extend([kind, u8::try_from(unit.len()).expect("a seed unit is short")]);
			data.extend_from_slice(unit);
		}
		data
	};
	let avc = units(
		0,
		&[&[0x67, 0x42], &[0x68, 0xce]],
		// The delimiter stays first.
		&[0, 0, 0, 1, 0x09, 0x10, 0, 0, 1, 0x65, 0x88],
		&[0, 0, 0, 1, 0x41, 0x9a],
	);
	let hevc = units(
		1,
		&[&[0x40, 1, 1], &[0x42, 1, 1], &[0x44, 1, 1]],
		&[0, 0, 0, 1, 0x46, 1, 0x10, 0, 0, 1, 0x26, 1, 1],
		&[0, 0, 0, 1, 0x02, 1, 1],
	);
	[layout, image, pairs, avc, hevc]
		.into_iter()
		.map(|data| Seed {
			target: "mediacodec",
			data,
		})
		.collect()
}

#[cfg(test)]
mod test;
