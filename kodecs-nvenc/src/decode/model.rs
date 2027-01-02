//! Every bounded history of one stream's access units, flushes, and pictures through a [`Decoder`]
//! on the scripted driver, whose resolution changes and whose calls fail, beside a reference of the
//! pictures it owes. The decoder and its pool drop at the end of each history, before the pictures
//! the caller still holds. The mock itself fails on a surface used while mapped, or a decoder used
//! or destroyed twice.

use std::collections::VecDeque;

use klaw::{Disabled, History, ReplayCx};

use super::{
	mock::{API, Driver, Event as Callback, Format, decode, driver},
	*,
};
use crate::cuda::mock::{Memory, Mock};

/// The surfaces the stream asks for, which the parser cycles through.
const SURFACES: u8 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	/// An access unit with a sequence header and one picture.
	Key(Shape, Option<Fault>),
	/// A sequence header of a format NVDEC cannot return.
	Unsupported,
	/// An access unit with one picture, which comes out before the reordered one, if any.
	Next(Option<Fault>),
	/// An access unit whose picture comes out after the next one.
	Reordered,
	Flush(Option<Fault>),
	/// The caller takes the next picture, and keeps it.
	Receive,
	/// A consumer stream (`cuStreamWaitEvent`) waits on the oldest held picture without taking it.
	Order(Option<Fault>),
	/// The caller reads its oldest picture, and drops it.
	Read(Option<Fault>),
	/// The stream ends and another starts, with the same pool.
	Reopen(Option<Fault>),
}

/// A picture size. The hardware decoder of a large one has room for small ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
	Small,
	Large,
}

impl Shape {
	fn size(self) -> Size {
		match self {
			Self::Small => Size::new(48, 16),
			Self::Large => Size::new(64, 16),
		}
	}
}

/// The next call to fail, by the name the mocks give it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
	/// Of NVDEC.
	Decoder(&'static str),
	/// Of CUDA.
	Device(&'static str),
}

/// Waiting for a copy, which leaves the driver using both ends of it.
const WAIT: Fault = Fault::Device("synchronize_event");
/// Ordering a consumer stream after a copy, likewise.
const WAIT_STREAM: Fault = Fault::Device("wait_event");
/// Marking the end of a copy, likewise.
const RECORD: Fault = Fault::Device("record_event");
/// Unmapping a surface, which leaves the driver using it.
const UNMAP: Fault = Fault::Decoder("unmap");
const RECONFIGURE: Fault = Fault::Decoder("reconfigure");
const PARSE: Fault = Fault::Decoder("parse");
const PARSER: Fault = Fault::Decoder("create_parser");

impl Fault {
	fn arm(self, device: &Mock) {
		match self {
			Self::Decoder(call) => driver(|driver| driver.fail.push(call)),
			Self::Device(call) => cuda::lock(&device.memory).fail.push(call),
		}
	}

	/// Whether the driver may go on using a surface, so it and its decoder are never freed.
	fn leaks(self) -> bool {
		[WAIT, WAIT_STREAM, RECORD, UNMAP].contains(&self)
	}
}

/// What a picture should be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Owed {
	timestamp: u64,
	size: Size,
	luma: u8,
}

/// A decoded picture waiting for its turn in output order.
#[derive(Clone, Copy, Debug)]
struct Waiting {
	surface: u8,
	owed: Owed,
}

/// What the stream decodes now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stream {
	/// Nothing until a sequence header.
	Headless,
	Decoding(Shape),
	/// Nothing of this format.
	Refused,
	/// Whatever follows a failure or the end of a stream: pictures may fail until a sequence
	/// header, but one that comes out is right.
	Unsure,
	Ended,
}

struct Reference {
	stream: Stream,
	/// The size of the last sequence header.
	size: Size,
	waiting: Option<Waiting>,
	/// Pictures for [`Decoder::receive`], and those the caller took.
	ready: VecDeque<Owed>,
	held: VecDeque<Owed>,
	/// Access units so far.
	units: u8,
	/// Surfaces used so far.
	surfaces: u8,
	/// The call that failed, as one may in each history.
	fault: Option<Fault>,
	/// Coverage.
	sizes: usize,
	recovered: bool,
	outlived: bool,
	reconfigured: bool,
	ordered_pending: bool,
}

struct Model {
	device: Arc<Mock>,
	/// Another CUDA context bound before every step so missing `bind()` calls fail immediately.
	other: Arc<Mock>,
	queue_depth: usize,
	pooled: bool,
	/// Whether calls fail, which can leak what the driver may still use.
	faults: bool,
}

struct Replay<'a> {
	model: &'a Model,
	config: Config,
	decoder: Option<Decoder>,
	held: VecDeque<Picture>,
	/// Pictures the caller could not read.
	unreadable: usize,
}

impl Reference {
	fn new() -> Self {
		Self {
			stream: Stream::Headless,
			size: Shape::Small.size(),
			waiting: None,
			ready: VecDeque::new(),
			held: VecDeque::new(),
			units: 0,
			surfaces: 0,
			fault: None,
			sizes: 0,
			recovered: false,
			outlived: false,
			reconfigured: false,
			ordered_pending: false,
		}
	}

	/// The next picture, in a surface the parser is not waiting to display.
	fn decode(&mut self) -> Waiting {
		loop {
			let surface = self.surfaces % SURFACES;
			self.surfaces += 1;
			if self.waiting.is_none_or(|waiting| waiting.surface != surface) {
				let owed = Owed {
					timestamp: self.units.into(),
					size: self.size,
					luma: 100 + self.units,
				};
				return Waiting { surface, owed };
			}
		}
	}
}

fn callbacks(picture: Waiting) -> [Callback; 2] {
	let surface = picture.surface.into();
	[decode(surface, picture.owed.luma), Callback::Display(surface)]
}

impl<'a> Replay<'a> {
	fn new(model: &'a Model) -> Self {
		*cuda::lock(&model.device.memory) = Memory::default();
		driver(|driver| {
			*driver = Driver::default();
			driver.device = Some(model.device.clone());
		});
		let mut config = Config::new(Codec::H264);
		config.queue_depth = NonZeroUsize::new(model.queue_depth).unwrap();
		if model.pooled {
			config.pool = Some(Pool::new(NonZeroUsize::MIN, Shape::Large.size()));
		}
		let mut replay = Self {
			model,
			config,
			decoder: None,
			held: VecDeque::new(),
			unreadable: 0,
		};
		replay.open();
		replay
	}

	fn open(&mut self) {
		self.decoder = Some(Decoder::with_driver(&API, self.model.device.shared(), &self.config).unwrap());
	}

	/// Arm `fault`, and run `call`, refusing the history if it never reached the fault.
	fn run<R>(&mut self, fault: Option<Fault>, call: impl FnOnce(&mut Self) -> R) -> Result<R, Disabled> {
		if let Some(fault) = fault {
			fault.arm(&self.model.device);
		}
		let result = call(self);
		let is_reached =
			driver(|driver| driver.fail.is_empty()) && cuda::lock(&self.model.device.memory).fail.is_empty();
		is_reached.then_some(result).ok_or(Disabled)
	}

	/// Give the decoder an access unit that makes `callbacks`.
	fn feed(
		&mut self,
		it: &Reference,
		fault: Option<Fault>,
		callbacks: Vec<Callback>,
	) -> Result<Result<(), Error>, Disabled> {
		driver(|driver| driver.packets = [callbacks].into());
		let timestamp = it.units.into();
		self.run(fault, |replay| {
			replay.decoder.as_mut().unwrap().decode(&[0, 0, 1, 9], timestamp)
		})
	}

	fn apply(&mut self, event: Event, it: &mut Reference, cx: &mut ReplayCx) -> Result<(), Disabled> {
		// Switch the thread-local CUDA context before every step so any operation or drop that
		// forgets to bind its own context fails in the mock.
		self.model.other.bind().unwrap();
		it.units += 1;
		match event {
			Event::Key(shape, fault) => {
				if it.stream == Stream::Ended {
					let refused = self.feed(it, None, vec![])?;
					cx.require(
						matches!(refused, Err(Error::Ended(_))),
						"an ended decoder takes nothing",
					);
					return Ok(());
				}
				it.waiting = None;
				let before = std::mem::replace(&mut it.size, shape.size());
				let picture = it.decode();
				let size = it.size;
				let mut events = vec![Callback::Sequence(Format {
					surfaces: SURFACES,
					..Format::new(size.width, size.height)
				})];
				events.extend(callbacks(picture));
				let result = self.feed(it, fault, events)?;
				cx.require(
					result.is_ok() || fault.is_some(),
					"a sequence header recovers from any failure",
				);
				it.stream = Stream::Decoding(shape);
				it.recovered |= it.fault.is_some() && result.is_ok();
				if fault == Some(PARSE) {
					// The driver never got to the sequence header.
					it.size = before;
				}
				it.sizes += usize::from(it.size != before);
				self.settle(it, fault, result, &[picture.owed], cx);
			}
			Event::Unsupported => {
				let format = Format {
					bit_depth: 10,
					..Format::new(64, 16)
				};
				let result = self.feed(it, None, vec![Callback::Sequence(format)])?;
				cx.require(matches!(result, Err(Error::Unsupported(_))), "ten bits do not fit NV12");
				it.waiting = None;
				it.stream = Stream::Refused;
			}
			Event::Next(fault) => {
				let created_before = cuda::lock(&self.model.device.memory).created_events;
				let picture = it.decode();
				let waiting = it.waiting.take();
				let mut events = callbacks(picture).to_vec();
				events.extend(waiting.map(|waiting| Callback::Display(waiting.surface.into())));
				let result = self.feed(it, fault, events)?;
				cx.require(
					cuda::lock(&self.model.device.memory).created_events == created_before,
					"steady-state decode creates no events",
				);
				let owed: Vec<_> = [picture].into_iter().chain(waiting).map(|it| it.owed).collect();
				self.settle(it, fault, result, &owed, cx);
			}
			Event::Reordered => {
				let picture = it.decode();
				let result = self.feed(it, None, vec![callbacks(picture)[0]])?;
				it.waiting = result.is_ok().then_some(picture);
				self.settle(it, None, result, &[], cx);
			}
			Event::Flush(fault) => {
				if it.stream == Stream::Ended {
					let refused = self.decoder.as_mut().unwrap().flush();
					cx.require(matches!(refused, Err(Error::Ended(_))), "an ended decoder stays ended");
					return Ok(());
				}
				let waiting = it.waiting.take();
				let display = waiting.map(|waiting| Callback::Display(waiting.surface.into()));
				driver(|driver| {
					driver.packets = [display.into_iter().chain([Callback::End]).collect()].into();
				});
				let result = self.run(fault, |replay| replay.decoder.as_mut().unwrap().flush())?;
				let owed: Vec<_> = waiting.into_iter().map(|waiting| waiting.owed).collect();
				if fault == Some(PARSER) {
					cx.require(matches!(result, Err(Error::Ended(_))), "no parser is left");
					it.ready.extend(owed);
					it.stream = Stream::Ended;
					return Ok(());
				}
				let may_fail = fault.is_some() || (it.stream == Stream::Unsure && waiting.is_some());
				cx.require(result.is_ok() || may_fail, "a flush succeeds");
				it.stream = match it.stream {
					// A refusal ends with its stream.
					Stream::Refused | Stream::Headless => Stream::Headless,
					_ => Stream::Unsure,
				};
				if result.is_ok() {
					it.ready.extend(owed);
				}
			}
			Event::Receive => {
				let picture = self.decoder.as_mut().unwrap().receive().ok_or(Disabled);
				cx.require(
					picture.is_ok() == !it.ready.is_empty(),
					"the decoder returns what it decoded",
				);
				self.held.push_back(picture?);
				it.held.extend(it.ready.pop_front());
			}
			Event::Order(fault) => {
				if self.held.is_empty() {
					return Err(Disabled);
				}
				let ordered_before = cuda::lock(&self.model.device.memory).ordered.len();
				let result = self.run(fault, |replay| {
					replay.held.front().unwrap().buffer.wait_stream(cuda::Stream::DEFAULT)
				})?;
				let ordered_after = cuda::lock(&self.model.device.memory).ordered.len();
				if fault.is_some() {
					cx.require(result.is_err(), "a failed wait_event reports an error");
					it.stream = Stream::Unsure;
				} else {
					let retired = matches!(it.fault, Some(WAIT | WAIT_STREAM));
					cx.require(result.is_ok() || retired, "ordering a usable picture succeeds");
					it.ordered_pending |= ordered_after > ordered_before;
				}
			}
			Event::Read(fault) => {
				let picture = self.held.pop_front().ok_or(Disabled)?;
				let owed = it.held.pop_front().unwrap();
				self.run(fault, |replay| replay.read(picture, owed, cx))?;
				if fault.is_some() {
					// The decoder may have lost the surface it was copied from.
					it.stream = Stream::Unsure;
				}
			}
			Event::Reopen(fault) => {
				self.run(fault, |replay| replay.decoder = None)?;
				self.open();
				it.outlived |= !it.held.is_empty();
				it.ready.clear();
				it.waiting = None;
				it.stream = Stream::Headless;
			}
		}
		Ok(())
	}

	/// An access unit that should return `owed` came back with `result`.
	fn settle(
		&mut self,
		it: &mut Reference,
		fault: Option<Fault>,
		result: Result<(), Error>,
		owed: &[Owed],
		cx: &mut ReplayCx,
	) {
		let is_expected = match (it.stream, &result) {
			// Reconfiguring falls back to a new decoder, and a lost surface may be an earlier one's.
			_ if fault.is_some() => result.is_err() || [Some(WAIT), Some(UNMAP), Some(RECONFIGURE)].contains(&fault),
			(Stream::Decoding(_), result) => result.is_ok(),
			(Stream::Headless | Stream::Refused, result) => matches!(result, Err(Error::Unsupported(_))),
			(Stream::Unsure, _) => true,
			// `apply` checks the calls an ended decoder refuses.
			(Stream::Ended, _) => false,
		};
		cx.require(is_expected, "an access unit's result matches the reference");
		if result.is_ok() {
			it.ready.extend(owed);
		} else {
			it.waiting = None;
		}
		if fault.is_some() {
			it.stream = Stream::Unsure;
		}
	}

	/// Check a picture against what it should be, unless the wait for its copy fails.
	fn read(&mut self, picture: Picture, owed: Owed, cx: &mut ReplayCx) {
		let mut nv12 = Vec::new();
		cx.require(picture.timestamp == owed.timestamp, "pictures keep their timestamps");
		cx.require(picture.buffer.size() == owed.size, "pictures keep their size");
		if picture.buffer.download(&mut nv12).is_err() {
			self.unreadable += 1;
			return;
		}
		let luma = (owed.size.width * owed.size.height) as usize;
		let is_whole =
			nv12[..luma].iter().all(|byte| *byte == owed.luma) && nv12[luma..].iter().all(|byte| *byte == !owed.luma);
		cx.require(is_whole && nv12.len() == luma * 3 / 2, "pictures keep their pixels");
	}

	/// Drop everything but the pictures the caller holds, then those too, and check what is left.
	fn finish(mut self, it: &mut Reference, cx: &mut ReplayCx) {
		self.model.other.bind().unwrap();
		self.decoder = None;
		self.model.other.bind().unwrap();
		self.config.pool = None;
		for owed in &it.held {
			self.model.other.bind().unwrap();
			let picture = self.held.pop_front().unwrap();
			self.read(picture, *owed, cx);
		}
		let may_lose = usize::from(matches!(it.fault, Some(WAIT | WAIT_STREAM)));
		cx.require(self.unreadable <= may_lose, "only a failed wait loses a picture");
		let leaks = it.fault.is_some_and(Fault::leaks);
		let created_decoders = driver(|driver| {
			cx.require(driver.is_empty() != leaks, "decoders and parsers are destroyed");
			cx.require(driver.mapped.len() == usize::from(leaks), "surfaces are unmapped");
			let decoders = 1 + usize::from(self.model.pooled) + usize::from(leaks);
			cx.require(driver.peak.0 <= decoders, "a stream holds one hardware decoder");
			cx.require(
				driver.peak.1 <= self.model.queue_depth + usize::from(leaks),
				"the queue bounds the mapped surfaces",
			);
			if self.model.pooled && it.fault.is_none() {
				cx.require(driver.created.len() <= 1, "the pool's decoder fits every size");
			}
			it.reconfigured = driver.created.len() == 1 && !driver.reconfigured.is_empty();
			driver.created.len()
		});
		// The surface, and the picture it was being copied to.
		let live = match it.fault {
			Some(UNMAP) => 1,
			Some(fault) if fault.leaks() => 2,
			_ => 0,
		};
		cx.require(self.model.device.live() == live, "device memory is freed");
		let memory = cuda::lock(&self.model.device.memory);
		cx.require(
			memory.streams == 0 && memory.events.is_empty(),
			"streams and events are destroyed",
		);
		if it.fault.is_none() {
			cx.require(
				memory.created_events == created_decoders * self.model.queue_depth,
				"events are created only at decoder setup",
			);
		} else {
			cx.require(
				memory.created_events <= (created_decoders + 1) * self.model.queue_depth,
				"no per-frame event creation under faults",
			);
		}
	}
}

impl History for Model {
	type Event = Event;
	type Observation = Reference;

	fn events(&self, _: &[Event], it: &Reference, out: &mut Vec<Event>) {
		let shapes = [Shape::Small, Shape::Large];
		out.extend(shapes.map(|shape| Event::Key(shape, None)));
		if !it.ready.is_empty() {
			out.push(Event::Receive);
		}
		if !it.held.is_empty() {
			out.push(Event::Order(None));
			out.push(Event::Read(None));
		}
		if it.units > 0 {
			out.push(Event::Reopen(None));
		}
		out.push(Event::Flush(None));
		if it.stream == Stream::Ended {
			return;
		}
		out.extend([Event::Unsupported, Event::Next(None)]);
		if it.waiting.is_none() {
			out.push(Event::Reordered);
		}
		if !self.faults || it.fault.is_some() {
			return;
		}
		out.extend(shapes.map(|shape| Event::Key(shape, Some(Fault::Decoder("create")))));
		out.extend(shapes.map(|shape| Event::Key(shape, Some(RECONFIGURE))));
		let faults = [
			PARSE,
			Fault::Decoder("decode"),
			Fault::Decoder("map"),
			Fault::Device("alloc"),
			Fault::Device("create_event"),
			Fault::Device("copy_async"),
			RECORD,
			WAIT,
			UNMAP,
		];
		for fault in faults {
			out.extend(shapes.map(|shape| Event::Key(shape, Some(fault))));
			out.push(Event::Next(Some(fault)));
		}
		out.extend([Fault::Decoder("end"), PARSER, WAIT, UNMAP].map(|fault| Event::Flush(Some(fault))));
		out.extend([WAIT, UNMAP].map(|fault| Event::Reopen(Some(fault))));
		if !it.held.is_empty() {
			out.push(Event::Order(Some(WAIT_STREAM)));
			out.extend([WAIT, UNMAP].map(|fault| Event::Read(Some(fault))));
		}
	}

	fn replay(&self, history: &[Event], cx: &mut ReplayCx) -> Result<Reference, Disabled> {
		let mut replay = Replay::new(self);
		let mut it = Reference::new();
		for &event in history {
			replay.apply(event, &mut it, cx)?;
			let ready = &replay.decoder.as_ref().unwrap().state.view().ready;
			cx.require(
				ready
					.iter()
					.map(|picture| picture.timestamp)
					.eq(it.ready.iter().map(|owed| owed.timestamp)),
				"nothing but the owed pictures is ready",
			);
			let fault = match event {
				Event::Key(_, fault) | Event::Next(fault) | Event::Flush(fault) => fault,
				Event::Order(fault) | Event::Read(fault) | Event::Reopen(fault) => fault,
				Event::Unsupported | Event::Reordered | Event::Receive => None,
			};
			it.fault = it.fault.or(fault);
		}
		replay.finish(&mut it, cx);
		Ok(it)
	}
}

/// Miri replays thousands of times slower, so it checks every history of two events, each ending in
/// the drop, and leaves the goals to deeper searches.
const MIRI_EVENTS: usize = 2;

fn check(queue_depth: usize, pooled: bool, faults: bool, events: usize) {
	let model = Model {
		device: Mock::new(),
		other: Mock::other(),
		queue_depth,
		pooled,
		faults,
	};
	let started = std::time::Instant::now();
	let search = klaw::history(model);
	if cfg!(miri) {
		search.up_to(MIRI_EVENTS).check().unwrap();
		return;
	}
	let mut search = search
		.up_to(events)
		.cover("two sizes at once", |_, it| it.sizes > 0 && it.ready.len() == 2)
		.cover("a held picture outlives its decoder", |_, it| it.outlived)
		.cover("ordered a pending copy", |_, it| it.ordered_pending)
		.cover("reconfigured", |_, it| it.reconfigured);
	if faults {
		search = search
			.cover("recovered", |_, it| it.recovered)
			.cover("ended", |_, it| it.stream == Stream::Ended);
	}
	let stats = search.check().unwrap().stats;
	println!(
		"queue {queue_depth}, pool {pooled}, faults {faults}: {stats:?} in {:?}",
		started.elapsed()
	);
}

#[test]
fn a_stream_with_its_own_decoder() {
	check(1, false, false, 6);
}

#[test]
fn a_stream_with_a_pool_and_a_queue() {
	check(2, true, false, 6);
}

#[test]
#[cfg_attr(miri, ignore = "the pooled one takes the same paths and more")]
fn leaks_only_what_a_failure_loses() {
	check(1, false, true, 5);
}

#[test]
fn leaks_only_what_a_failure_loses_with_a_pool_and_a_queue() {
	check(2, true, true, 5);
}
