//! The fuzz target's body, which the tests also run.
use crate::{
	Codec, FrameRate, Mode,
	policy::{Knob, Refusal, Timestamps, apply, buffer_bytes, crop, is_keyframe, refuse_fields, retune},
};
use std::num::NonZeroU32;

/// Check every decision a stream or driver can influence.
pub fn policy(data: &[u8]) {
	framing(data);
	let mut input = Input(data);
	picture(&mut input);
	bitrate(&mut input);
	timestamps(&mut input);
}

/// Bytes taken in order, then zeros.
struct Input<'a>(&'a [u8]);

impl Input<'_> {
	fn byte(&mut self) -> u8 {
		self.0.split_off_first().copied().unwrap_or(0)
	}

	fn word(&mut self) -> u32 {
		u32::from_le_bytes([(); 4].map(|()| self.byte()))
	}

	fn nonzero(&mut self) -> NonZeroU32 {
		NonZeroU32::new(self.word()).unwrap_or(NonZeroU32::MIN)
	}

	/// A small even number most of the time, otherwise anything.
	fn edge(&mut self) -> i64 {
		match self.byte() {
			0xff => i64::from(self.word().cast_signed()) << (self.byte() % 32),
			byte => i64::from(byte % 32) * 2,
		}
	}
}

fn framing(data: &[u8]) {
	let _ = refuse_fields(data);
	for codec in [Codec::H264, Codec::H265] {
		let key = is_keyframe(codec, data);
		// B.1 allows more zeros before the first start code and after the last unit.
		if data.starts_with(&[0, 0]) {
			assert_eq!(is_keyframe(codec, &[&[0], data].concat()), key, "leading zero");
		}
		assert_eq!(is_keyframe(codec, &[data, &[0]].concat()), key, "trailing zero");
		// A valid unit neither hides a damaged one nor changes what a slice says.
		let (parameters, idr): (&[u8], &[u8]) = match codec {
			Codec::H264 => (&[0, 0, 1, 0x68, 1], &[0, 0, 1, 0x65, 1]),
			Codec::H265 => (&[0, 0, 1, 0x44, 1, 1], &[0, 0, 1, 0x26, 1, 1]),
		};
		if key.is_ok() {
			assert_eq!(is_keyframe(codec, &[data, parameters].concat()), key);
			assert_eq!(is_keyframe(codec, &[data, idr].concat()), Ok(true));
		}
	}
}

fn picture(input: &mut Input) {
	let coded = (input.edge() as u32, input.edge() as u32);
	let aperture = (!input.byte().is_multiple_of(4)).then(|| (input.edge(), input.edge(), input.edge(), input.edge()));
	let Ok(crop) = crop(coded, aperture) else { return };
	let (width, height) = (crop.width.get(), crop.height.get());
	assert!(u64::from(crop.x) + u64::from(width) <= coded.0.into());
	assert!(u64::from(crop.y) + u64::from(height) <= coded.1.into());
	assert!([crop.x, crop.y, width, height].iter().all(|edge| edge % 2 == 0));

	let hostile = input.word();
	if let Ok(stride) = crop.stride(Some(hostile)) {
		assert!(i32::try_from(stride).is_ok());
		let _ = crop.pack(input.0, stride);
	}
	if coded.0 > 64 || coded.1 > 64 {
		return;
	}
	let coded = [coded.0, coded.1].map(|size| size as usize);
	let stride = coded[0] + usize::from(input.byte());
	let rows = coded[1] * 3 / 2;
	let sample = |row: usize, column: usize| (row * 31 + column * 7) as u8;
	let mut picture = vec![0xaa; stride * rows];
	for (row, bytes) in picture.chunks_exact_mut(stride).enumerate() {
		for (column, byte) in bytes[..coded[0]].iter_mut().enumerate() {
			*byte = sample(row, column);
		}
	}
	let packed = crop.pack(&picture, stride);
	if coded.iter().any(|size| size % 2 != 0) {
		assert!(packed.is_err(), "NV12 has no odd sizes");
		return;
	}
	let packed = packed.expect("a whole picture");
	let [x, y, width, height] = [crop.x, crop.y, width, height].map(|edge| edge as usize);
	assert_eq!(packed.len(), width * height * 3 / 2);
	for (row, bytes) in packed.chunks_exact(width).enumerate() {
		let from = if row < height {
			y + row
		} else {
			coded[1] + y / 2 + row - height
		};
		for (column, &byte) in bytes.iter().enumerate() {
			assert_eq!(byte, sample(from, x + column), "row {row} column {column}");
		}
	}
	let least = stride * (rows - 1) + coded[0];
	assert_eq!(crop.pack(&picture[..least], stride).as_deref(), Ok(&packed[..]));
	assert!(crop.pack(&picture[..least - 1], stride).is_err(), "a short last row");
}

/// The knobs of an MFT as writes land on them.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Knobs {
	mean: NonZeroU32,
	peak: NonZeroU32,
	buffer: NonZeroU32,
}

impl Knobs {
	fn set(&mut self, knob: Knob, value: NonZeroU32) {
		match knob {
			Knob::Mean => self.mean = value,
			Knob::Peak => self.peak = value,
			Knob::Buffer => self.buffer = value,
		}
	}
}

fn bitrate(input: &mut Input) {
	let (current, target, floor) = (input.nonzero(), input.nonzero(), input.nonzero());
	let rate = FrameRate {
		numerator: input.nonzero(),
		denominator: input.nonzero(),
	};
	let flags = input.byte();
	let vbr = flags & 1 != 0;
	let mode = if vbr { Mode::PeakConstrainedVbr } else { Mode::Cbr };
	let opened = Knobs {
		mean: current,
		peak: current,
		buffer: buffer_bytes(current, rate, floor),
	};
	let wanted = Knobs {
		mean: target,
		peak: if vbr { target } else { current },
		buffer: if flags & 2 != 0 {
			buffer_bytes(target, rate, floor)
		} else {
			opened.buffer
		},
	};
	let writes = retune(
		mode,
		current,
		target,
		(flags & 2 != 0).then_some(opened.buffer),
		rate,
		floor,
	);

	// `refused` is past the writes when none is.
	let refused = usize::from(input.byte() % 4);
	let landed = flags & 4 != 0;
	let (mut knobs, mut call) = (opened, 0);
	let outcome = apply(&writes, |knob, value| {
		let refuse = call == refused;
		call += 1;
		if !refuse || landed {
			knobs.set(knob, value);
		}
		assert!(!vbr || knobs.mean <= knobs.peak, "{knobs:?}");
		assert!(knobs.buffer >= floor.min(opened.buffer), "{knobs:?}");
		match (refuse, landed) {
			(false, _) => Ok(()),
			(true, false) => Err(Refusal::Unchanged(())),
			(true, true) => Err(Refusal::Unknown(())),
		}
	});
	assert_eq!(outcome.is_ok(), refused >= writes.len());
	match outcome {
		Ok(()) => assert_eq!(knobs, wanted),
		Err(refused) => {
			assert!(refused.restored);
			assert_eq!(knobs, opened);
		}
	}
}

/// Play an encoder without reordering that drops some pictures, against a plain list.
fn timestamps(input: &mut Input) {
	let mut timestamps = Timestamps::default();
	let mut model: Vec<(i64, i64)> = Vec::new();
	let mut time = 0;
	while !input.0.is_empty() {
		match input.byte() % 4 {
			0 | 1 => {
				time += 1 + i64::from(input.byte());
				let timestamp = i64::from(input.word().cast_signed());
				timestamps.submit(time, timestamp);
				model.push((time, timestamp));
				if model.len() > 256 {
					model.remove(0);
				}
			}
			2 if !model.is_empty() => {
				let (shown, timestamp) = model.remove(usize::from(input.byte()) % model.len());
				assert_eq!(timestamps.take(Some(shown)), Some(timestamp));
				assert!(!timestamps.contains(shown));
				let decoded = shown + i64::from(input.byte().cast_signed());
				timestamps.prune(shown, decoded);
				if decoded <= shown {
					model.retain(|&(time, _)| time >= decoded);
				}
			}
			_ => {
				let oldest = (!model.is_empty()).then(|| model.remove(0).1);
				assert_eq!(timestamps.take(None), oldest);
			}
		}
		assert!(model.iter().all(|&(time, _)| timestamps.contains(time)));
	}
	for (time, timestamp) in model {
		assert_eq!(timestamps.take(Some(time)), Some(timestamp));
	}
	assert_eq!(timestamps.take(None), None, "nothing else is left");
}
