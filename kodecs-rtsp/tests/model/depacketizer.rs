//! Every bounded sequence of RTP and RTCP packets through a video [`Depacketizer`], whose sequence
//! numbers and clock both wrap within the first few.

use klaw::{Disabled, History, ReplayCx};
use kodecs_rtsp::{Depacketizer, Description, Error, SenderReport};
use std::num::NonZeroUsize;

const FIRST_SEQUENCE: u16 = u16::MAX - 1;
const FIRST_CLOCK: u32 = u32::MAX - 1;
const TICKS: u32 = 3000;
const START_CODE: [u8; 4] = [0, 0, 0, 1];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	Media {
		/// Whether the packet before it was lost.
		gap: bool,
		/// Whether its timestamp starts another picture.
		next: bool,
		part: Part,
		marker: bool,
	},
	/// The last packet again.
	Replay,
	/// The packet before the last one.
	Backward,
	/// The next sequence number, with another payload type.
	Foreign,
	/// A sender report five ticks after the last packet.
	Report,
	BadReport,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
	Parameters,
	Slice,
	Start,
	Middle,
	End,
	/// A forbidden header.
	Bad,
}

/// The access unit being assembled, by the rules of RFC 6184 and RFC 7798.
#[derive(Default)]
struct Picture {
	data: Vec<u8>,
	/// How many parameter sets it holds.
	parameters: usize,
	/// Its timestamp, until its marker.
	time: Option<i64>,
	/// Whether it misses a packet, so it never comes out.
	damaged: bool,
	/// Whether a fragmented NAL unit is unfinished.
	fragment: bool,
	/// Whether it has a slice.
	slice: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct Unit {
	data: Vec<u8>,
	parameters: usize,
	timestamp: i64,
	received: usize,
	loss: u64,
	random_access: bool,
}

struct Model {
	hevc: bool,
	/// Room for three small NAL units.
	limit: usize,
}

struct Reference {
	picture: Picture,
	/// Sequence numbers used, including lost ones, and the ticks since the first packet.
	packets: u16,
	ticks: i64,
	started: bool,
	/// When the last media packet arrived.
	received: usize,
	/// Losses no output has reported yet.
	loss: u64,
	ignored: u64,
	early: bool,
	error: Option<Error>,
	/// Coverage.
	frames: usize,
	discarded: usize,
	recovered: bool,
}

impl Picture {
	fn append(&mut self, limit: usize, bytes: &[u8]) -> Result<(), Error> {
		self.data.extend_from_slice(bytes);
		match self.data.len() > limit {
			true => Err(Error::Limit),
			false => Ok(()),
		}
	}
}

impl Reference {
	/// End the picture, returning it unless it lost a packet or has no slice yet.
	fn finish(&mut self, received: usize) -> Result<Option<Unit>, Error> {
		if self.picture.damaged {
			self.picture = Picture::default();
			self.discarded += 1;
			return Ok(None);
		}
		if self.picture.fragment {
			return Err(Error::Payload);
		}
		let timestamp = self.picture.time.take().unwrap();
		if !self.picture.slice {
			// Parameter sets marked on their own lead the next picture.
			return Ok(None);
		}
		let picture = std::mem::take(&mut self.picture);
		self.frames += 1;
		self.recovered |= self.discarded > 0;
		Ok(Some(Unit {
			data: picture.data,
			parameters: picture.parameters,
			timestamp,
			received,
			loss: std::mem::take(&mut self.loss),
			// Every slice is of an IDR picture.
			random_access: true,
		}))
	}

	fn push(&mut self, model: &Model, part: Part, marker: bool) -> Result<(), Error> {
		let (parameters, slice) = model.nals();
		let limit = model.limit;
		let it = &mut self.picture;
		if it.damaged {
			return Ok(());
		}
		if part == Part::Bad || (marker && matches!(part, Part::Start | Part::Middle)) {
			return Err(Error::Payload);
		}
		if matches!(part, Part::Parameters | Part::Slice | Part::Start) {
			if it.fragment {
				return Err(Error::Payload);
			}
			let nal = if part == Part::Parameters { parameters } else { slice };
			it.append(limit, &START_CODE)?;
			it.append(limit, &nal)?;
			it.parameters += usize::from(part == Part::Parameters);
			it.slice |= part == Part::Slice;
			it.fragment = part == Part::Start;
		} else if it.fragment {
			it.append(limit, &[7])?;
			it.fragment = part != Part::End;
			it.slice |= part == Part::End;
		} else if it.slice {
			return Err(Error::Payload);
		} else {
			// Joined in the middle of a NAL unit.
			it.damaged = true;
		}
		Ok(())
	}

	fn media(&mut self, model: &Model, event: Event, now: usize) -> Result<Vec<Unit>, Error> {
		let Event::Media {
			gap,
			next,
			part,
			marker,
		} = event
		else {
			unreachable!("{event:?} is not media");
		};
		let mut units = Vec::new();
		if gap {
			self.loss += 1;
			self.picture.damaged |= self.picture.time.is_some();
		}
		// Another timestamp ends a picture whose marker was left out.
		if next && self.picture.time.is_some() {
			units.extend(self.finish(self.received)?);
		}
		self.received = now;
		self.picture.time = Some(self.ticks);
		self.push(model, part, marker)?;
		if marker {
			units.extend(self.finish(now)?);
		}
		Ok(units)
	}
}

impl Model {
	/// A whole parameter set and a whole slice.
	fn nals(&self) -> (Vec<u8>, Vec<u8>) {
		match self.hevc {
			true => (vec![33 << 1, 1, 1], vec![19 << 1, 1, 0x80]),
			false => (vec![0x67, 1], vec![0x65, 0x80]),
		}
	}

	fn payload(&self, part: Part) -> Vec<u8> {
		let (parameters, slice) = self.nals();
		let header = if self.hevc { 2 } else { 1 };
		let fragment = |flags: u8, body: u8| match self.hevc {
			true => vec![49 << 1, 1, flags | 19, body],
			false => vec![0x7c, flags | 5, body],
		};
		match part {
			Part::Parameters => parameters,
			Part::Start => fragment(0x80, slice[header]),
			Part::Slice => slice,
			Part::Middle => fragment(0, 7),
			Part::End => fragment(0x40, 7),
			Part::Bad => vec![0x80, 1, 1],
		}
	}

	fn packet(&self, it: &Reference, back: u16, part: Part, marker: bool, foreign: bool) -> Vec<u8> {
		let kind = if foreign { 97 } else { 96 };
		let sequence = FIRST_SEQUENCE.wrapping_add(it.packets).wrapping_sub(1 + back);
		let clock = FIRST_CLOCK.wrapping_add(it.ticks as u32);
		let mut packet = vec![128, kind | (u8::from(marker) << 7)];
		packet.extend(sequence.to_be_bytes());
		packet.extend(clock.to_be_bytes());
		packet.extend(1u32.to_be_bytes());
		packet.extend(self.payload(part));
		packet
	}
}

impl History for Model {
	type Event = Event;
	type Observation = Reference;

	fn events(&self, _: &[Event], it: &Reference, out: &mut Vec<Event>) {
		if it.error.is_some() {
			return;
		}
		out.extend([Event::Report, Event::BadReport]);
		if it.started {
			out.extend([Event::Replay, Event::Backward, Event::Foreign]);
		}
		for (part, marker) in [
			(Part::Parameters, false),
			(Part::Parameters, true),
			(Part::Slice, false),
			(Part::Slice, true),
			(Part::Start, false),
			(Part::Start, true),
			(Part::Middle, false),
			(Part::End, false),
			(Part::End, true),
			(Part::Bad, false),
		] {
			out.push(Event::Media {
				gap: false,
				next: false,
				part,
				marker,
			});
			if it.started {
				out.push(Event::Media {
					gap: true,
					next: false,
					part,
					marker,
				});
				out.push(Event::Media {
					gap: false,
					next: true,
					part,
					marker,
				});
				out.push(Event::Media {
					gap: true,
					next: true,
					part,
					marker,
				});
			}
		}
	}

	fn replay(&self, history: &[Event], cx: &mut ReplayCx) -> Result<Reference, Disabled> {
		let format = if self.hevc {
			"H265/90000"
		} else {
			"H264/90000\na=fmtp:96 packetization-mode=1"
		};
		let sdp = format!("v=0\nm=video 0 RTP/AVP 96\na=rtpmap:96 {format}\n");
		let description = Description::parse("rtsp://camera/live", sdp.as_bytes()).unwrap();
		let track = description.streams[0].track().unwrap();
		let mut depacketizer = Depacketizer::new(&track, NonZeroUsize::new(self.limit).unwrap()).unwrap();
		let mut it = Reference {
			picture: Picture::default(),
			packets: 0,
			ticks: 0,
			started: false,
			received: 0,
			loss: 0,
			ignored: 0,
			early: false,
			error: None,
			frames: 0,
			discarded: 0,
			recovered: false,
		};
		for (now, &event) in history.iter().enumerate() {
			if it.error.is_some() {
				return Err(Disabled);
			}
			let (packet, expected) = match event {
				Event::Report | Event::BadReport => {
					let expected = match event {
						Event::BadReport => Err(Error::Rtcp),
						_ if !it.started => {
							it.early = true;
							Ok(vec![])
						}
						_ => Ok(vec![SenderReport {
							ntp: 7,
							timestamp: it.ticks + 5,
						}]),
					};
					let mut report = vec![128, 200, 0, 6, 0, 0, 0, 1];
					report.extend(7u64.to_be_bytes());
					report.extend(FIRST_CLOCK.wrapping_add(it.ticks as u32).wrapping_add(5).to_be_bytes());
					report.extend([0; 8]);
					if event == Event::BadReport {
						report.pop();
					}
					let reports = depacketizer.rtcp(&report);
					it.error = expected.as_ref().err().copied();
					cx.require(reports == expected, "sender reports match the reference");
					continue;
				}
				Event::Media {
					gap,
					next,
					part,
					marker,
				} => {
					it.packets += 1 + u16::from(gap);
					it.ticks += i64::from(if next { TICKS } else { 0 });
					let packet = self.packet(&it, 0, part, marker, false);
					let expected = it.media(self, event, now);
					(packet, expected)
				}
				Event::Replay => (self.packet(&it, 0, Part::Slice, true, false), Ok(vec![])),
				Event::Backward => (self.packet(&it, 1, Part::Slice, true, false), Err(Error::Rtp)),
				Event::Foreign => {
					it.packets += 1;
					it.ignored += 1;
					(self.packet(&it, 0, Part::Slice, true, true), Ok(vec![]))
				}
			};
			let batch = depacketizer.rtp(now, &packet);
			it.error = expected.as_ref().err().copied();
			let batch = batch.map(|batch| {
				let report = (!it.started && it.early).then_some(SenderReport { ntp: 7, timestamp: 5 });
				cx.require(batch.report == report, "the first packet dates an early report");
				let units = batch.frames.into_iter().map(|frame| Unit {
					data: frame.data.to_vec(),
					parameters: frame.parameters.len(),
					timestamp: frame.timestamp,
					received: frame.received,
					loss: frame.loss,
					random_access: frame.random_access,
				});
				units.collect::<Vec<_>>()
			});
			it.started = true;
			cx.require(batch == expected, "access units match the reference");
			cx.require(depacketizer.ignored() == it.ignored, "other payload types are counted");
		}
		if it.error.is_some() {
			let packet = self.packet(&it, 0, Part::Slice, true, false);
			cx.require(depacketizer.rtp(9, &packet).err() == Some(Error::State), "poisoned rtp");
			cx.require(depacketizer.rtcp(&[]) == Err(Error::State), "poisoned rtcp");
		}
		Ok(it)
	}

	fn quiet(&self, it: &Reference) -> Result<(), &'static str> {
		it.error.is_some().then_some(()).ok_or("Stuck")
	}
}

fn check(hevc: bool, depth: usize) {
	let model = Model {
		hevc,
		limit: if hevc { 21 } else { 18 },
	};
	let started = std::time::Instant::now();
	let report = klaw::history(model)
		.up_to(depth)
		.cover("recovered after a discard", |_, it| it.recovered && it.error.is_none())
		.cover("wrapped", |_, it| it.packets > 3 && it.frames == 2)
		.cover("parameters lead", |_, it| {
			it.frames == 1 && it.packets == 2 && it.loss == 0
		})
		.cover("over the limit", |_, it| it.error == Some(Error::Limit))
		.check()
		.unwrap();
	println!("hevc {hevc}: {:?} in {:?}", report.stats, started.elapsed());
}

#[test]
fn avc() {
	check(false, 4);
}

#[test]
fn hevc() {
	check(true, 4);
}
