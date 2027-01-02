//! The body of the `nvdec_*` fuzz targets: a script of access units, flushes, driver failures, and
//! streams sharing a [`Pool`], and a model of the pictures they should return.
//!
//! An input is a list of [`Step`](Fuzz::step)s, after the first stream's configuration.

use core::ffi::c_int;
use std::{
	collections::{BTreeMap, VecDeque},
	ops::ControlFlow,
};

use super::{
	mock::{API, Event, Format, driver, reset_to},
	*,
};
use crate::{cuda::mock::Mock, fuzz::Bytes, sys::cuviddec::cudaVideoChromaFormat};

/// The driver calls a script can fail. `destroy` is absent as its status goes nowhere.
const DRIVER_CALLS: [&str; 8] = [
	"create_parser",
	"parse",
	"end",
	"create",
	"reconfigure",
	"decode",
	"map",
	"unmap",
];

/// The CUDA calls a script can fail.
const DEVICE_CALLS: [&str; 8] = [
	"bind",
	"alloc",
	"create_stream",
	"copy",
	"synchronize",
	"create_event",
	"record_event",
	"synchronize_event",
];

/// The most callbacks one input makes, so that its pictures take a bounded time to copy.
const MAX_EVENTS: usize = 512;

/// The most idle decoders the pool keeps.
const MAX_IDLE: usize = 2;

pub(crate) fn run(codec: Codec, data: &[u8]) -> usize {
	let device = reset_to(Mock::fuzz());
	let mut fuzz = Fuzz {
		input: Bytes::new(data),
		codec,
		pool: Pool::new(NonZeroUsize::new(MAX_IDLE).unwrap(), Size::new(128, 96)),
		device,
		stream: None,
		held: VecDeque::new(),
		faulted: false,
		events: 0,
		units: 0,
		depth: 0,
		pictures: 0,
	};
	fuzz.open();
	while fuzz.step().is_continue() {}
	fuzz.finish()
}

struct Fuzz<'a> {
	input: Bytes<'a>,
	codec: Codec,
	device: Arc<Mock>,
	pool: Pool,
	/// None once one fails to open.
	stream: Option<(Decoder, Model)>,
	/// Pictures the caller has not let go of, oldest first, which outlive their decoders.
	held: VecDeque<Held>,
	/// Whether any call was told to fail, which excuses errors and leaks.
	faulted: bool,
	/// How many callbacks the input made so far. The low byte is the next picture's luma.
	events: usize,
	units: u64,
	/// The deepest queue of any stream.
	depth: usize,
	pictures: usize,
}

struct Held {
	picture: Picture,
	/// None when a failure left the model unable to tell.
	luma: Option<u8>,
}

impl Fuzz<'_> {
	/// Runs what the low three bits of the next byte pick, with the rest as its argument.
	fn step(&mut self) -> ControlFlow<()> {
		let Some(byte) = self.input.next() else {
			return ControlFlow::Break(());
		};
		if self.events >= MAX_EVENTS {
			return ControlFlow::Break(());
		}
		let argument = usize::from(byte >> 3);
		match byte & 7 {
			0..=3 => self.packet(argument, false),
			4 => self.packet(argument, true),
			5 => (0..=argument).for_each(|_| {
				if let Some(held) = self.held.pop_front() {
					self.verify(held);
				}
			}),
			6 => {
				self.faulted = true;
				match argument {
					0..8 => driver(|driver| driver.fail.push(DRIVER_CALLS[argument])),
					_ => self.device.refuse(DEVICE_CALLS[argument % 8]),
				}
			}
			_ => self.open(),
		}
		ControlFlow::Continue(())
	}

	/// Ends the stream and opens another: bits 0-2 of the next byte are the queue depth less one, bits
	/// 3-4 the deinterlacing, bit 5 whether to use the pool, and bits 6 and 7 whether a scale and a
	/// size follow.
	fn open(&mut self) {
		self.stream = None;
		let flags = self.input.byte();
		let mut config = Config::new(self.codec);
		config.queue_depth = NonZeroUsize::new(usize::from(flags & 7) + 1).unwrap();
		config.deinterlace = match (flags >> 3) & 3 {
			0 => Deinterlace::Auto,
			1 => Deinterlace::Off,
			_ => Deinterlace::Always,
		};
		config.pool = (flags & 0x20 != 0).then(|| self.pool.clone());
		config.scale = (flags & 0x40 != 0).then(|| Size::new(self.input.byte().into(), self.input.byte().into()));
		config.size = (flags & 0x80 != 0).then(|| Size::new(side(self.input.byte()), side(self.input.byte())));
		self.depth = self.depth.max(config.queue_depth.get());

		let valid = config.scale.is_none_or(|scale| scale.check_nv12().is_ok())
			&& (config.size).is_none_or(|size| size.width <= 4096 && size.height <= 4096);
		match Decoder::with_driver(&API, self.device.shared(), &config) {
			Ok(decoder) => {
				assert!(valid, "opened {config:?}");
				self.stream = Some((decoder, Model::new(self.codec, config.scale)));
			}
			Err(error) => assert!(!valid || self.faulted, "refused {config:?}: {error}"),
		}
	}

	/// Decodes an access unit, or ends the stream, during which the driver makes `count` callbacks.
	fn packet(&mut self, count: usize, end: bool) {
		let script = self.input.rest();
		let mut events: Vec<Event> = (0..count).map(|_| self.event()).collect();
		let script = &script[..script.len() - self.input.rest().len()];
		if end {
			events.push(Event::End);
		}
		let Some((decoder, model)) = &mut self.stream else {
			return;
		};

		self.units += 1;
		// Distinct tags in no order, as any must come back whole.
		let tag = self.units.wrapping_mul(0x9e37_79b9_7f4a_7c15);
		let timestamp = (!end).then_some(tag);
		let ended = decoder.parser.is_err();
		driver(|driver| {
			// A call that failed before the parser ran leaves its script behind.
			driver.packets.clear();
			driver.packets.push_back(events.clone());
		});
		let result = match timestamp {
			Some(timestamp) => decoder.decode(script, timestamp),
			None => decoder.flush(),
		};
		let pictures: Vec<Picture> = std::iter::from_fn(|| decoder.receive()).collect();
		// The one failure that keeps its pictures: a flush drained the stream but could not start another.
		let drained = end && !ended && matches!(result, Err(Error::Ended(_)));
		if ended {
			assert!(
				matches!(result, Err(Error::Ended(_))),
				"an ended decoder went on: {result:?}"
			);
		}
		if let Err(error) = &result {
			let expected = !model.clone().packet(&events, timestamp).certain;
			assert!(self.faulted || expected, "{events:?} failed: {error}");
			if !drained {
				assert!(pictures.is_empty(), "a failed call returned pictures");
				// A failed bind left the packet unparsed. All references
				// survive unless flush replaced the parser.
				if end || driver(|d| d.packets.is_empty()) {
					model.fail();
				}
				return;
			}
		}

		let Outcome {
			pictures: expected,
			impossible,
			..
		} = model.packet(&events, timestamp);
		assert_eq!(impossible, None, "{events:?} succeeded");
		assert_eq!(pictures.len(), expected.len(), "{events:?}");
		for (picture, expected) in pictures.into_iter().zip(expected) {
			if let Some(timestamp) = expected.timestamp {
				assert_eq!(picture.timestamp, timestamp, "{events:?}");
			}
			if let Some(size) = expected.size {
				assert_eq!(picture.buffer.size(), size, "{events:?}");
			}
			self.pictures += 1;
			self.held.push_back(Held {
				picture,
				luma: expected.luma,
			});
		}
	}

	/// Reads a callback: its kind from the low three bits of a byte, and its surface from the rest.
	fn event(&mut self) -> Event {
		let byte = self.input.byte();
		let index = c_int::from(byte >> 3);
		let decode = |index, second_field| Event::Decode {
			index,
			luma: self.events as u8,
			second_field,
		};
		let event = match byte & 7 {
			0 => Event::Sequence(format(&mut self.input, self.codec)),
			1 | 2 => decode(index, false),
			3 => decode(index, true),
			4..=6 => Event::Display(index),
			_ => match index {
				0 => decode(-1, false),
				1 => decode(c_int::MAX, false),
				2 => Event::Display(-1),
				3 => Event::Display(c_int::MAX),
				_ => Event::End,
			},
		};
		self.events += 1;
		event
	}

	/// Checks that a picture still holds what was decoded, whatever was decoded since.
	fn verify(&self, Held { picture, luma }: Held) {
		let size = picture.buffer.size();
		let mut nv12 = Vec::with_capacity(size.width as usize * size.height as usize * 3 / 2);
		let (address, capacity) = (nv12.as_mut_ptr(), nv12.capacity());
		if let Err(error) = picture.buffer.download(&mut nv12) {
			assert!(self.faulted, "a picture was lost: {error}");
			if nv12.capacity() == 0 {
				// It leaked the vector to a copy that may still run. Many inputs would run out of memory.
				//
				// SAFETY: the vector had room, so it was never moved, and the mock's copies end at once.
				drop(unsafe { Vec::<u8>::from_raw_parts(address, 0, capacity) });
			}
			return;
		}
		let (y, uv) = nv12.split_at(size.width as usize * size.height as usize);
		let luma = luma.unwrap_or(y[0]);
		assert_eq!(uv.len(), y.len() / 2);
		assert!(y.iter().all(|sample| *sample == luma), "a picture's luma changed");
		assert!(uv.iter().all(|sample| *sample == !luma), "a picture's chroma changed");
	}

	fn finish(mut self) -> usize {
		self.stream = None;
		while let Some(held) = self.held.pop_front() {
			self.verify(held);
		}
		self.pool = Pool::new(NonZeroUsize::MIN, Size::new(2, 2));
		if !self.faulted {
			driver(|driver| {
				assert!(driver.is_empty(), "the driver has objects left");
				let (decoders, mapped) = driver.peak;
				assert!(decoders <= MAX_IDLE + 1, "{decoders} decoders at once");
				assert!(mapped <= self.depth, "{mapped} surfaces mapped at once");
			});
			self.device.assert_released();
		}
		// SAFETY: this pins no memory.
		unsafe { self.device.scrap() };
		self.pictures
	}
}

/// A side of a picture: any small one, or one no GPU decodes.
fn side(byte: u8) -> u32 {
	match byte {
		255 => 4112,
		byte => byte.into(),
	}
}

/// Reads a sequence header: its width, height, and surfaces, then flags. Bits 0-2 make it interlaced,
/// 10-bit, or 4:4:4. Bit 3 says that what to crop from each side follows, and bit 4 that AV1's largest
/// size does.
fn format(input: &mut Bytes<'_>, codec: Codec) -> Format {
	let (width, height) = (side(input.byte()), side(input.byte()));
	let surfaces = input.byte();
	let flags = input.byte();
	let mut format = Format {
		surfaces,
		progressive: flags & 1 == 0,
		bit_depth: if flags & 2 == 0 { 8 } else { 10 },
		..Format::new(width, height)
	};
	if flags & 4 != 0 {
		format.chroma = cudaVideoChromaFormat::cudaVideoChromaFormat_444;
	}
	if flags & 8 != 0 {
		// Signed, so a side can lie outside the picture.
		let mut inset = || c_int::from(input.byte() as i8);
		let [_, _, right, bottom] = format.crop;
		format.crop = [inset(), inset(), right - inset(), bottom - inset()];
	}
	if flags & 16 != 0 && codec == Codec::Av1 {
		format.max = Some(Size::new(side(input.byte()), side(input.byte())));
	}
	format
}

/// What the decoder should return, worked out from the callbacks alone.
#[derive(Clone)]
struct Model {
	codec: Codec,
	scale: Option<Size>,
	/// Whether nothing failed since the last sequence header, so the rest is exact.
	known: bool,
	/// The size of the pictures that come out, from the last sequence header.
	output: Option<Size>,
	/// The surfaces that header asked for.
	surfaces: c_int,
	slots: BTreeMap<c_int, Slot>,
}

/// What a surface holds.
#[derive(Clone, Copy)]
struct Slot {
	timestamp: Option<u64>,
	luma: u8,
	/// Whether it was decoded since the last sequence header, which may have replaced the decoder.
	fresh: bool,
}

/// What a packet should do.
#[derive(Default)]
struct Outcome {
	pictures: Vec<Expected>,
	/// Whether it must succeed when no driver call fails.
	certain: bool,
	/// Why it cannot succeed.
	impossible: Option<&'static str>,
}

/// What a picture should be, each part `None` when an earlier failure hides it.
struct Expected {
	timestamp: Option<u64>,
	size: Option<Size>,
	luma: Option<u8>,
}

impl Model {
	fn new(codec: Codec, scale: Option<Size>) -> Self {
		Self {
			codec,
			scale,
			known: true,
			output: None,
			surfaces: 0,
			slots: BTreeMap::new(),
		}
	}

	/// A call failed somewhere in its callbacks.
	fn fail(&mut self) {
		self.known = false;
		self.output = None;
		self.slots.clear();
	}

	fn packet(&mut self, events: &[Event], current: Option<u64>) -> Outcome {
		let mut outcome = Outcome {
			certain: self.known,
			..Outcome::default()
		};
		let (mut decodes, mut displays) = (0, 0);
		for event in events {
			match *event {
				Event::Sequence(format) => match self.sequence(format) {
					Ok(()) => {}
					Err(why) => outcome.impossible = Some(why),
				},
				Event::Decode {
					index,
					luma,
					second_field,
				} => {
					decodes += 1;
					self.surface(index, &mut outcome);
					if current.is_none() {
						outcome.impossible = Some("a decode callback during drain");
					}
					if decodes > 16 {
						outcome.impossible = Some("over 16 pictures in one access unit");
					}
					// Only a second field whose first is still waiting shares its time.
					let first = (self.slots.get(&index))
						.filter(|_| second_field)
						.and_then(|slot| slot.timestamp);
					// Whether a first field was waiting is unknown after a failure.
					let timestamp = first.or(current.filter(|_| self.known || !second_field));
					let slot = Slot {
						timestamp,
						luma,
						fresh: true,
					};
					self.slots.insert(index, slot);
				}
				Event::Display(index) => {
					displays += 1;
					self.surface(index, &mut outcome);
					outcome.certain &= displays <= self.surfaces + 2;
					let picture = self.display(index, current, &mut outcome);
					outcome.pictures.push(picture);
				}
				Event::End => {}
			}
		}
		if current.is_none() {
			self.slots.clear();
		}
		outcome.certain &= outcome.impossible.is_none();
		outcome
	}

	/// Checks a surface the driver names.
	fn surface(&self, index: c_int, outcome: &mut Outcome) {
		if self.known && self.output.is_none() {
			outcome.impossible = Some("a picture before any sequence header");
		}
		if !(0..32).contains(&index) {
			outcome.impossible = Some("a surface no decoder has");
		}
		// A decoder can have more surfaces than its sequence header asked for.
		outcome.certain &= index < self.surfaces;
	}

	fn display(&mut self, index: c_int, current: Option<u64>, outcome: &mut Outcome) -> Expected {
		let slot = self.slots.get_mut(&index);
		if self.known && slot.is_none() {
			outcome.impossible = Some("a picture that was never decoded");
		}
		outcome.certain &= slot.as_ref().is_some_and(|slot| slot.fresh);
		let luma = slot.as_ref().map(|slot| slot.luma);
		let timestamp = match self.codec {
			// AV1 shows a picture any number of times, each at the time of the access unit showing it.
			Codec::Av1 => current.or(slot.and_then(|slot| slot.timestamp)),
			_ => slot.and_then(|slot| slot.timestamp.take()),
		};
		if self.known && timestamp.is_none() {
			outcome.impossible = Some("a picture without a time");
		}
		Expected {
			timestamp,
			size: self.output,
			luma,
		}
	}

	/// Takes a sequence header, or says why it must be refused.
	fn sequence(&mut self, format: Format) -> Result<(), &'static str> {
		let Size { width, height } = format.coded;
		if format.bit_depth != 8 || format.chroma != cudaVideoChromaFormat::cudaVideoChromaFormat_420 {
			return Err("a format NV12 cannot hold");
		}
		if !(48..=4096).contains(&width) || !(16..=4096).contains(&height) {
			return Err("a size outside the GPU's limits");
		}
		if format.surfaces > 32 {
			return Err("over 32 surfaces");
		}
		let [left, top, right, bottom] = format.crop.map(i64::from);
		if left < 0 || top < 0 || right > width.into() || bottom > height.into() {
			return Err("a display area outside the picture");
		}
		let (across, down) = (right - left, bottom - top);
		if across < 1 || down < 1 || (self.scale.is_none() && (across < 2 || down < 2)) {
			return Err("an empty display area");
		}
		let even = |side: i64| u32::try_from(side / 2 * 2).unwrap();
		self.output = Some(self.scale.unwrap_or_else(|| Size::new(even(across), even(down))));
		self.surfaces = format.surfaces.max(1).into();
		self.known = true;
		if self.codec == Codec::Av1 {
			// An unchanged decoder may keep its reference pictures. The
			// driver can also replace it, so a display is no longer certain.
			for slot in self.slots.values_mut() {
				slot.fresh = false;
			}
		} else {
			self.slots.clear();
		}
		Ok(())
	}
}

/// Scripts for H.264 and H.265. Each names a scenario [`crate::decode`]'s tests cover one at a time.
pub(crate) const SEEDS: &[(&str, &[u8])] = &[
	("decode_during_drain", &[0, 8, 0, 64, 32, 4, 0, 12, 1]),
	// A 64x32 sequence of 4 surfaces, two pictures shown out of order, and a flush.
	("reordered", &[0x01, 0x18, 0, 64, 32, 4, 0, 1, 9, 0x10, 12, 4, 0x04]),
	// Pictures left for the flush, then a new stream reusing the decoder.
	(
		"flushed",
		&[
			0x01, 0x18, 0, 64, 32, 4, 0, 1, 9, 0x14, 4, 12, 0x18, 0, 64, 32, 4, 0, 1, 4,
		],
	),
	// A smaller picture reconfigures the decoder, and a larger one replaces it, around held pictures.
	(
		"resized",
		&[
			0x03, 0x18, 0, 128, 64, 4, 0, 1, 4, 0x18, 0, 64, 32, 4, 0, 1, 4, 0x18, 0, 200, 100, 4, 0, 1, 4,
		],
	),
	// Two fields in two access units, interlaced.
	("fields", &[0x00, 0x10, 0, 64, 32, 4, 1, 1, 0x10, 3, 4]),
	// An odd crop, then the same stream scaled.
	(
		"cropped",
		&[
			0x00, 0x18, 0, 64, 32, 4, 8, 2, 0, 1, 1, 1, 4, 0x07, 0x40, 32, 16, 0x18, 0, 64, 32, 4, 8, 2, 0, 1, 1, 1, 4,
		],
	),
	// Two streams passing one decoder through the pool, the second smaller.
	(
		"pooled",
		&[
			0x20, 0x18, 0, 128, 96, 4, 0, 1, 4, 0x07, 0x20, 0x18, 0, 64, 32, 4, 0, 1, 4,
		],
	),
	// A 10-bit header refused, and the stream after it.
	(
		"refused",
		&[0x00, 0x08, 0, 64, 32, 4, 2, 0x08, 1, 0x18, 0, 64, 32, 4, 0, 1, 4],
	),
	// A picture whose surface cannot be unmapped, which retires the decoder, then another sequence.
	(
		"unmapped",
		&[
			0x00, 0x3e, 0x18, 0, 64, 32, 4, 0, 1, 4, 0x2d, 0x10, 9, 12, 0x18, 0, 64, 32, 4, 0, 1, 4,
		],
	),
	// A size change the driver refuses, so a new decoder takes over.
	(
		"unreconfigured",
		&[0x00, 0x18, 0, 128, 64, 4, 0, 1, 4, 0x26, 0x18, 0, 64, 32, 4, 0, 1, 4],
	),
	// A flush that drains its picture but cannot start another stream.
	("ended", &[0x00, 0x10, 0, 64, 32, 4, 0, 1, 0x06, 0x0c, 4, 0x08, 9]),
];

/// Scripts for AV1, which shows pictures again and declares a largest size.
pub(crate) const AV1_SEEDS: &[(&str, &[u8])] = &[
	(
		"bind_before_repeat",
		&[0, 16, 0, 64, 32, 4, 0, 1, 70, 0, 16, 0, 64, 32, 4, 0, 4],
	),
	("show_after_drain", &[0, 16, 0, 64, 32, 4, 0, 1, 4, 8, 4]),
	("repeated_header", &[0, 16, 0, 64, 32, 4, 0, 1, 16, 0, 64, 32, 4, 0, 4]),
	// One picture shown by three access units.
	(
		"shown_again",
		&[0x01, 0x18, 0, 64, 32, 4, 0, 1, 4, 0x08, 4, 0x08, 4, 0x04],
	),
	// Room for the largest size declared, which a later sequence reconfigures to.
	(
		"spatial",
		&[
			0x00, 0x18, 0, 64, 32, 4, 16, 128, 64, 1, 4, 0x18, 0, 128, 64, 4, 16, 128, 64, 1, 4,
		],
	),
	// A largest size past the GPU's, and a picture left for the flush.
	("oversized", &[0x00, 0x10, 0, 64, 32, 4, 16, 255, 255, 1, 0x0c, 4]),
	// A failed copy, and the next keyframe.
	(
		"uncopied",
		&[0x00, 0x5e, 0x18, 0, 64, 32, 4, 0, 1, 4, 0x18, 0, 64, 32, 4, 0, 1, 4],
	),
];
