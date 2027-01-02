//! Every bounded history of one [`Encoder`] on the scripted driver, beside a reference of its queue,
//! its registrations, and what a failed call costs. The encoder drops at the end of each history,
//! whatever it was doing. The inputs' memory is really allocated and freed, so running this under
//! Miri also checks that nothing is used after that or leaked.

use std::{collections::VecDeque, num::NonZeroUsize};

use klaw::{Disabled, History, ReplayCx};

use super::{
	mock::{API, Driver, driver},
	*,
};
use crate::{cuda::mock::Mock, sys::nvEncodeAPI::NVENCSTATUS};

const SIZE: Size = Size::new(4, 2);
const RETUNED: u32 = 500_000;
const GENERIC: NVENCSTATUS = NVENCSTATUS::NV_ENC_ERR_GENERIC;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	/// Submit the caller's buffer of this number.
	Submit(usize, Force, Option<Refusal>),
	Receive(Option<Lost>),
	Flush(Option<Lost>),
	/// Retune the bitrate, which the driver may refuse.
	Bitrate {
		refused: bool,
	},
	/// Let go of the buffer of this number, and allocate another.
	Replace(usize),
	/// Drop the encoder while a call fails. Any other history ends by dropping it with none failing.
	Drop(Teardown),
}

/// A driver failure while submitting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refusal {
	Register,
	Map,
	Encode,
	/// The encode, and then the unmap that takes the input back.
	EncodeAndUnmap,
	/// The driver keeps the picture without a promise to finish it.
	NeedMoreInput,
	/// Unregistering memory whose buffer is gone.
	Unregister,
}

/// A driver failure while reading a picture, after this many of the same call succeed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Lost {
	call: Read,
	after: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Read {
	Lock,
	Unlock,
	Unmap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Teardown {
	EndOfStream,
	Read(Lost),
	Unregister,
	DestroyOutput,
}

const READS: [Read; 3] = [Read::Lock, Read::Unlock, Read::Unmap];

impl Read {
	fn name(self) -> &'static str {
		match self {
			Self::Lock => "lock",
			Self::Unlock => "unlock",
			Self::Unmap => "unmap",
		}
	}

	fn function(self) -> &'static str {
		match self {
			Self::Lock => "NvEncLockBitstream",
			Self::Unlock => "NvEncUnlockBitstream",
			Self::Unmap => "NvEncUnmapInputResource",
		}
	}
}

/// How a call failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failed {
	Full,
	Invalid,
	Call(&'static str),
	Ended(&'static str),
}

impl From<Error> for Failed {
	fn from(error: Error) -> Self {
		match error {
			Error::QueueFull => Self::Full,
			Error::Invalid(_) => Self::Invalid,
			Error::Call { call, .. } => Self::Call(call),
			Error::Ended { call, .. } => Self::Ended(call),
			error => panic!("{error:?}"),
		}
	}
}

/// A picture the encoder should hold.
#[derive(Clone, Copy, Debug)]
struct Queued {
	memory: usize,
	/// Its place among those the driver was given.
	place: u8,
	keyframe: bool,
	finished: bool,
}

/// What the encoder's contract says, with memory numbered in the order it was allocated.
struct Reference {
	depth: usize,
	queue: VecDeque<Queued>,
	/// The memory of each of the caller's buffers.
	buffers: Vec<usize>,
	allocated: usize,
	registered: Vec<usize>,
	/// Memory the driver may still use, so it is never freed, and the part of it that was retired.
	leaked: Vec<usize>,
	retired: Vec<usize>,
	/// How many pictures the driver was given.
	given: u8,
	ended: Option<&'static str>,
	/// Whether a call has failed, as one may in each history.
	faulted: bool,
	dropped: bool,
	/// Coverage.
	received: usize,
	salvaged: bool,
}

impl Reference {
	fn new(depth: usize) -> Self {
		Self {
			depth,
			queue: VecDeque::new(),
			// One more than the queue takes.
			buffers: (0..=depth).collect(),
			allocated: depth + 1,
			registered: Vec::new(),
			leaked: Vec::new(),
			retired: Vec::new(),
			given: 0,
			ended: None,
			faulted: false,
			dropped: false,
			received: 0,
			salvaged: false,
		}
	}

	fn is_queued(&self, memory: usize) -> bool {
		self.queue.iter().any(|queued| queued.memory == memory)
	}

	/// Memory that is still allocated.
	fn live(&self) -> usize {
		let held = |memory: &usize| {
			self.buffers.contains(memory)
				|| self.is_queued(*memory)
				|| self.registered.contains(memory)
				|| self.leaked.contains(memory)
		};
		(0..self.allocated).filter(held).count()
	}

	fn check_open(&self) -> Result<(), Failed> {
		self.ended.map_or(Ok(()), |call| Err(Failed::Ended(call)))
	}

	/// The session is over, and every unfinished picture lost with its memory.
	fn end(&mut self, call: &'static str) -> Failed {
		self.ended = Some(call);
		let (finished, lost): (Vec<_>, Vec<_>) = self.queue.drain(..).partition(|queued| queued.finished);
		self.queue.extend(finished);
		for Queued { memory, .. } in lost {
			self.registered.retain(|it| *it != memory);
			self.leaked.push(memory);
			self.retired.push(memory);
		}
		Failed::Ended(call)
	}

	fn submit(&mut self, buffer: usize, force: Force, refusal: Option<Refusal>) -> Result<(), Failed> {
		self.check_open()?;
		if self.queue.len() == self.depth {
			return Err(Failed::Full);
		}
		let memory = self.buffers[buffer];
		if self.is_queued(memory) {
			return Err(Failed::Invalid);
		}
		// Only now does the encoder let go of memory whose buffer is gone.
		self.release(refusal == Some(Refusal::Unregister), |it, memory| {
			!it.buffers.contains(&memory) && !it.is_queued(memory)
		});
		if !self.registered.contains(&memory) {
			if refusal == Some(Refusal::Register) {
				return Err(Failed::Call("NvEncRegisterResource"));
			}
			self.registered.push(memory);
		}
		if refusal == Some(Refusal::Map) {
			return Err(Failed::Call("NvEncMapInputResource"));
		}
		let picture = Queued {
			memory,
			place: self.given,
			keyframe: force == Force::Idr,
			finished: false,
		};
		self.given += 1;
		match refusal {
			Some(Refusal::Encode) => return Err(Failed::Call("NvEncEncodePicture")),
			Some(Refusal::EncodeAndUnmap) => {
				self.queue.push_back(picture);
				return Err(self.end("NvEncUnmapInputResource"));
			}
			Some(Refusal::NeedMoreInput) => {
				self.queue.push_back(picture);
				return Err(self.end("NvEncEncodePicture"));
			}
			_ => self.queue.push_back(picture),
		}
		Ok(())
	}

	/// Unregister memory, the first of which the driver may refuse to give back.
	fn release(&mut self, refused: bool, which: impl Fn(&Self, usize) -> bool) {
		let mut gone: Vec<_> = self.registered.iter().copied().filter(|it| which(self, *it)).collect();
		self.registered.retain(|it| !gone.contains(it));
		if refused && !gone.is_empty() {
			self.leaked.push(gone.remove(0));
		}
	}

	fn receive(&mut self, lost: Option<Lost>) -> Result<Option<Queued>, Failed> {
		if !self.queue.front().is_some_and(|queued| queued.finished) {
			self.check_open()?;
			if let (Some(lost), false) = (lost, self.queue.is_empty()) {
				return Err(self.end(lost.call.function()));
			}
		}
		let picture = self.queue.pop_front();
		self.received += usize::from(picture.is_some());
		self.salvaged |= picture.is_some() && self.ended.is_some();
		Ok(picture)
	}

	fn flush(&mut self, lost: Option<Lost>) -> Result<(), Failed> {
		self.check_open()?;
		let mut after = lost.map(|lost| lost.after);
		for index in 0..self.queue.len() {
			if self.queue[index].finished {
				continue;
			}
			if after == Some(0) {
				return Err(self.end(lost.unwrap().call.function()));
			}
			after = after.map(|after| after - 1);
			self.queue[index].finished = true;
		}
		Ok(())
	}

	/// The encoder drops, returning how many outputs it destroys.
	fn drop(&mut self, teardown: Option<Teardown>) -> usize {
		let _ = self.flush(match teardown {
			Some(Teardown::Read(lost)) => Some(lost),
			_ => None,
		});
		self.release(teardown == Some(Teardown::Unregister), |_, _| true);
		self.queue.clear();
		self.dropped = true;
		if self.ended.is_none() { self.depth } else { 0 }
	}
}

struct Model {
	codec: Codec,
	depth: usize,
	/// Whether driver calls fail, which can leak what the driver may still use.
	faults: bool,
}

struct Replay {
	device: Arc<Mock>,
	encoder: Option<Encoder>,
	buffers: Vec<Arc<cuda::Buffer>>,
}

fn buffer(device: &Arc<Mock>) -> Arc<cuda::Buffer> {
	Arc::new(device.wrap(SIZE, 4, vec![0; 12]))
}

fn fail(call: &'static str, status: NVENCSTATUS) {
	driver(|driver| driver.fail.push((call, status)));
}

fn lose(lost: Lost) {
	driver(|driver| driver.fail_after = Some((lost.after, lost.call.name(), GENERIC)));
}

/// Refuse the history if a failure it scripted was never reached.
fn reached() -> Result<(), Disabled> {
	match driver(|driver| driver.fail.is_empty() && driver.fail_after.is_none()) {
		true => Ok(()),
		false => Err(Disabled),
	}
}

impl Replay {
	fn new(model: &Model) -> Self {
		driver(|driver| {
			*driver = Driver::default();
			driver.echo = true;
		});
		let device = Mock::new();
		let rate = Rate::Constant {
			bitrate: NonZeroU32::new(1_000_000).unwrap(),
			buffer: NonZeroU32::new(100_000).unwrap(),
		};
		let framerate = Framerate::new(NonZeroU32::new(30).unwrap(), NonZeroU32::MIN);
		let mut config = Config::new(model.codec, SIZE, framerate, rate, Color::BT601);
		config.queue_depth = NonZeroUsize::new(model.depth).unwrap();
		Self {
			encoder: Some(Encoder::with_driver(&API, device.shared(), &config).unwrap()),
			buffers: (0..=model.depth).map(|_| buffer(&device)).collect(),
			device,
		}
	}

	fn apply(&mut self, event: Event, it: &mut Reference, cx: &mut ReplayCx) -> Result<(), Disabled> {
		let encoder = self.encoder.as_mut().ok_or(Disabled)?;
		match event {
			Event::Submit(index, force, refusal) => {
				match refusal {
					None => {}
					Some(Refusal::Register) => fail("register", GENERIC),
					Some(Refusal::Map) => fail("map", GENERIC),
					Some(Refusal::Encode) => fail("encode", GENERIC),
					Some(Refusal::EncodeAndUnmap) => {
						fail("encode", GENERIC);
						fail("unmap", GENERIC);
					}
					Some(Refusal::NeedMoreInput) => fail("encode", NVENCSTATUS::NV_ENC_ERR_NEED_MORE_INPUT),
					Some(Refusal::Unregister) => fail("unregister", GENERIC),
				}
				let result = encoder.submit(self.buffers[index].clone(), force).map_err(Failed::from);
				reached()?;
				cx.require(
					result == it.submit(index, force, refusal),
					"submit matches the reference",
				);
			}
			Event::Receive(lost) => {
				if let Some(lost) = lost {
					lose(lost);
				}
				let mut out = vec![0xFF];
				let result = encoder.receive(&mut out).map_err(Failed::from);
				reached()?;
				let expected = it.receive(lost);
				// A failure leaves the caller's vector alone.
				let data = match expected {
					Ok(Some(picture)) => vec![0xFF, picture.place],
					_ => vec![0xFF],
				};
				cx.require(out == data, "receive appends its own picture");
				let matches = match (&result, expected) {
					(Ok(Some(encoded)), Ok(Some(picture))) => {
						let returned = it.buffers.iter().position(|memory| *memory == picture.memory);
						let is_input = returned.is_none_or(|index| Arc::ptr_eq(&self.buffers[index], &encoded.input));
						encoded.keyframe == picture.keyframe && is_input
					}
					(Ok(None), Ok(None)) => true,
					(Err(error), Err(expected)) => *error == expected,
					_ => false,
				};
				cx.require(matches, "receive matches the reference");
			}
			Event::Flush(lost) => {
				if let Some(lost) = lost {
					lose(lost);
				}
				let result = encoder.flush().map_err(Failed::from);
				reached()?;
				cx.require(result == it.flush(lost), "flush matches the reference");
			}
			Event::Bitrate { refused } => {
				if refused {
					fail("reconfigure", GENERIC);
				}
				let result = encoder
					.set_bitrate(NonZeroU32::new(RETUNED).unwrap())
					.map_err(Failed::from);
				reached()?;
				let expected = it.check_open().and(match refused {
					true => Err(Failed::Call("NvEncReconfigureEncoder")),
					false => Ok(()),
				});
				cx.require(result == expected, "set_bitrate matches the reference");
				if result.is_ok() {
					let (params, settings) = driver(|driver| *driver.settings.last().unwrap());
					cx.require(
						settings.rcParams.averageBitRate == RETUNED,
						"the driver takes the bitrate",
					);
					if encoder.config.codec == Codec::Av1 {
						// SAFETY: AV1 sessions populate the AV1 codec config arm.
						let av1 = unsafe { settings.encodeCodecConfig.av1Config };
						cx.require(
							params.encodeGUID == crate::sys::nvEncodeAPI::NV_ENC_CODEC_AV1_GUID
								&& av1.repeatSeqHdr() == 1
								&& av1.outputAnnexBFormat() == 0
								&& av1.chromaFormatIDC() == 1
								&& av1.inputPixelBitDepthMinus8() == 0
								&& av1.pixelBitDepthMinus8() == 0,
							"AV1 reconfigure preserves sequence header and format settings",
						);
					}
				}
			}
			Event::Replace(index) => {
				self.buffers[index] = buffer(&self.device);
				it.buffers[index] = it.allocated;
				it.allocated += 1;
			}
			Event::Drop(teardown) => {
				match teardown {
					Teardown::EndOfStream => fail("eos", GENERIC),
					Teardown::Read(lost) => lose(lost),
					Teardown::Unregister => fail("unregister", GENERIC),
					Teardown::DestroyOutput => fail("destroy_output", GENERIC),
				}
				self.close();
				reached()?;
				Self::closed(it.drop(Some(teardown)), cx);
			}
		}
		Ok(())
	}

	fn close(&mut self) {
		driver(|driver| driver.calls.clear());
		self.encoder = None;
	}

	/// The dropped encoder ended its stream, destroyed `outputs`, and last of all its session, once.
	fn closed(outputs: usize, cx: &mut ReplayCx) {
		driver(|driver| {
			let count = |name| driver.calls.iter().filter(|call| **call == name).count();
			cx.require(driver.calls.first() == Some(&"eos"), "dropping ends the stream first");
			cx.require(count("destroy_output") == outputs, "outputs in use are left alone");
			cx.require(driver.calls.last() == Some(&"destroy_encoder"), "the session goes last");
			cx.require(driver.destroyed.len() == 1, "the session goes once");
		});
	}

	/// What the driver and the device hold is what the reference says.
	fn settle(&self, it: &Reference, cx: &mut ReplayCx) {
		cx.require(
			self.device.live() == it.live(),
			"memory lives exactly as long as its users",
		);
		driver(|driver| {
			cx.require(
				driver.inputs.len() == it.registered.len() + it.leaked.len(),
				"registrations match the reference",
			);
			let unread = it.queue.iter().filter(|queued| !queued.finished).count() + it.retired.len();
			let mapped = driver.inputs.values().filter(|(_, mapped)| *mapped).count();
			cx.require(mapped == unread, "only unfinished pictures stay mapped");
		});
	}
}

impl History for Model {
	type Event = Event;
	type Observation = Reference;

	fn events(&self, _: &[Event], it: &Reference, out: &mut Vec<Event>) {
		if it.dropped {
			return;
		}
		let may_fail = self.faults && !it.faulted;
		// Every free buffer is alike, and so is every queued one.
		let queued = |index: &usize| it.is_queued(it.buffers[*index]);
		let free = (0..it.buffers.len()).find(|index| !queued(index));
		if let Some(index) = free {
			out.extend([Force::None, Force::Idr].map(|force| Event::Submit(index, force, None)));
			if may_fail {
				let refusals = [
					Refusal::Register,
					Refusal::Map,
					Refusal::Encode,
					Refusal::EncodeAndUnmap,
					Refusal::NeedMoreInput,
					Refusal::Unregister,
				];
				out.extend(refusals.map(|refusal| Event::Submit(index, Force::None, Some(refusal))));
			}
		}
		if let Some(index) = (0..it.buffers.len()).find(queued) {
			out.push(Event::Submit(index, Force::None, None));
		}
		out.extend([
			Event::Receive(None),
			Event::Flush(None),
			Event::Bitrate { refused: false },
		]);
		out.extend(
			(0..it.buffers.len())
				.filter(|index| it.registered.contains(&it.buffers[*index]))
				.map(Event::Replace),
		);
		if may_fail {
			out.push(Event::Bitrate { refused: true });
			out.extend(READS.map(|call| Event::Receive(Some(Lost { call, after: 0 }))));
			for after in 0..self.depth {
				out.extend(READS.map(|call| Event::Flush(Some(Lost { call, after }))));
				out.extend(READS.map(|call| Event::Drop(Teardown::Read(Lost { call, after }))));
			}
			out.extend([Teardown::EndOfStream, Teardown::Unregister, Teardown::DestroyOutput].map(Event::Drop));
		}
	}

	fn replay(&self, history: &[Event], cx: &mut ReplayCx) -> Result<Reference, Disabled> {
		let mut replay = Replay::new(self);
		let mut it = Reference::new(self.depth);
		for &event in history {
			replay.apply(event, &mut it, cx)?;
			it.faulted |= match event {
				Event::Submit(_, _, refusal) => refusal.is_some(),
				Event::Receive(lost) | Event::Flush(lost) => lost.is_some(),
				Event::Bitrate { refused } => refused,
				Event::Replace(_) => false,
				Event::Drop(_) => true,
			};
			replay.settle(&it, cx);
			if let Some(encoder) = &replay.encoder {
				cx.require(
					encoder.is_full() == (it.queue.len() == it.depth),
					"is_full matches the queue",
				);
			}
		}
		// Where the history stopped, before the encoder drops.
		let end = Reference {
			queue: it.queue.clone(),
			buffers: it.buffers.clone(),
			registered: it.registered.clone(),
			leaked: it.leaked.clone(),
			retired: it.retired.clone(),
			..it
		};
		if replay.encoder.is_some() {
			replay.close();
			Replay::closed(it.drop(None), cx);
			replay.settle(&it, cx);
		}
		for (buffer, memory) in replay.buffers.iter().zip(&it.buffers) {
			let is_usable = !it.retired.contains(memory);
			cx.require(buffer.address().is_ok() == is_usable, "only lost inputs are retired");
		}
		replay.buffers.clear();
		it.buffers.clear();
		replay.settle(&it, cx);
		driver(|driver| {
			cx.require(
				driver.outputs.len() <= it.retired.len(),
				"every picture not lost was read",
			);
		});
		Ok(end)
	}

	fn quiet(&self, it: &Reference) -> Result<(), &'static str> {
		match it.dropped {
			true => Ok(()),
			false => Err("Stuck"),
		}
	}
}

/// Miri replays thousands of times slower, so it checks every history of two events, each ending in
/// the drop, and leaves the goals to deeper searches.
const MIRI_EVENTS: usize = 2;

fn check(codec: Codec, depth: usize, faults: bool, events: usize) {
	let started = std::time::Instant::now();
	let search = klaw::history(Model { codec, depth, faults });
	if cfg!(miri) {
		search.up_to(MIRI_EVENTS).check().unwrap();
		return;
	}
	let mut search = search.up_to(events).cover("emptied a full queue", |model, it| {
		it.received == model.depth && it.queue.is_empty()
	});
	if faults {
		search = search
			.cover("ended", |_, it| it.ended.is_some())
			.cover("leaked a registration", |_, it| it.leaked.len() > it.retired.len())
			.cover_quiet("lost a picture while dropping", |_, it| !it.retired.is_empty());
	}
	if depth > 1 {
		search = search.cover("kept two registrations", |_, it| {
			it.registered.len() == 2 && it.queue.is_empty()
		});
	}
	if faults && depth > 1 {
		search = search.cover("received a finished picture after the end", |_, it| it.salvaged);
	}
	let stats = search.check().unwrap().stats;
	println!(
		"{codec} depth {depth}, faults {faults}: {stats:?} in {:?}",
		started.elapsed()
	);
}

#[test]
fn a_queue_of_one() {
	check(Codec::H264(Profile::High), 1, false, 7);
}

#[test]
fn a_queue_of_two() {
	check(Codec::H264(Profile::High), 2, false, 7);
}

#[test]
#[cfg_attr(miri, ignore = "a deeper queue only adds histories")]
fn a_queue_of_three() {
	check(Codec::H264(Profile::High), 3, false, 7);
}

#[test]
#[cfg_attr(miri, ignore = "the queued one takes the same paths")]
fn leaks_only_what_a_failure_loses() {
	check(Codec::H264(Profile::High), 1, true, 6);
}

#[test]
fn leaks_only_what_a_failure_loses_from_a_queue() {
	check(Codec::H264(Profile::High), 2, true, 6);
}

#[test]
fn av1_a_queue_of_two() {
	check(Codec::Av1, 2, false, 7);
}

#[test]
fn av1_leaks_only_what_a_failure_loses_from_a_queue() {
	check(Codec::Av1, 2, true, 6);
}
