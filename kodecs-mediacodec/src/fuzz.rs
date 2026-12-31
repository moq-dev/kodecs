//! The body of the `mediacodec` fuzz target: what a device tells the crate, on every
//! host. It is here so that `just test` runs it too.

use std::mem::MaybeUninit;

use bytes::Bytes;

use crate::encode::I420;
use crate::picture::{self, Layout, Plane};
use crate::state::{EncoderState, TimestampQueue, has_parameter_sets};
use crate::{Codec, Timestamp};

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
pub fn mediacodec(data: &[u8]) {
	let mut input = Input(data);
	match input.byte() % 4 {
		0 => encoder_input(&mut input),
		1 => decoder_output(&mut input),
		2 => timestamps(&mut input),
		_ => access_units(&mut input),
	}
}

/// Lays a picture out as a device asks, and reads it back.
fn encoder_input(input: &mut Input<'_>) {
	let [width, height] = [(); 2].map(|()| 2 + 2 * usize::from(input.byte() % 16));
	let Ok(layout) = Layout::new(Some(input.int()), Some(input.int()), width, height) else {
		return;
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
		return;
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
}

/// Reads an image whose size, crop, and planes are the device's.
fn decoder_output(input: &mut Input<'_>) {
	let (width, height) = (input.int(), input.int());
	let crop = (input.int(), input.int(), input.int(), input.int());
	let Ok(window) = picture::visible(width, height, crop) else {
		return;
	};
	let [left, top, columns, rows] = [window.left, window.top, window.width, window.height].map(i64::from);
	assert!(left + columns <= width.into() && top + rows <= height.into());
	assert!([left, top, columns, rows].iter().all(|value| value % 2 == 0) && columns > 0 && rows > 0);

	let strides = [(); 3].map(|()| [(); 2].map(|()| usize::from(input.byte())));
	let data = input.0;
	let planes = strides.map(|[row, pixel]| Plane { data, row, pixel });
	let Ok(picture) = picture::read_i420(planes, window) else {
		return;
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
}

/// Pairs outputs in any order, with any drops, with the frames they came from.
fn timestamps(input: &mut Input<'_>) {
	let mut queue = TimestampQueue::default();
	let mut fed = 0;
	let (mut last, mut newest) = (Timestamp::ZERO, Timestamp::ZERO);
	while !input.0.is_empty() {
		let back = i64::from(input.byte());
		if back < 128 {
			queue.push(fed, Timestamp::from_micros(1 + fed as u64));
			fed += 1;
			continue;
		}
		let sample = fed - (back - 128);
		let pending = queue.contains(sample);
		let timestamp = queue.take(sample);
		if pending {
			assert_eq!(timestamp, Timestamp::from_micros(1 + sample as u64));
			assert!(!queue.contains(sample));
		} else {
			// The last again, or a later frame's, but never one of a frame passed over.
			assert!(timestamp == last || timestamp > newest);
		}
		assert!(timestamp.as_micros() <= fed as u64);
		last = timestamp;
		newest = newest.max(timestamp);
		assert!(queue.len() <= TimestampQueue::LIMIT);
	}
}

/// Feeds config buffers, keyframes, and other pictures to the encoder's output side.
fn access_units(input: &mut Input<'_>) {
	let codec = if input.byte().is_multiple_of(2) {
		Codec::H264
	} else {
		Codec::H265
	};
	let mut state = EncoderState::new(codec);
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
		if !keyframe || has_parameter_sets(codec, unit) {
			assert_eq!(frame.data, unit);
			continue;
		}
		assert!(has_parameter_sets(codec, &frame.data));
		// The sets went in at one place, and the rest is as the device gave it.
		let start = unit.iter().zip(&frame.data).take_while(|(a, b)| a == b).count();
		assert!((0..=start).any(|start| frame.data.ends_with(&unit[start..])));
	}
}

#[cfg(test)]
mod test;
