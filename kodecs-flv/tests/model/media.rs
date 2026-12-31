//! Every bounded sequence of records under every enhanced header, written by the crate and by a
//! reference encoder that follows E-RTMP v2, then read back whole and truncated.

use klaw::{Disabled, History, ReplayCx};
use kodecs_flv::{
	AudioMessage, AudioPacket, CodecTrack, CodedFrame, Error, FourCC, FrameType, MetadataFrameType, Track, TrackList,
	Tracks, VideoMessage, VideoPacket,
};

/// The most and least a signed 24-bit composition time holds.
const MOST: i32 = 0x7f_ffff;
const LEAST: i32 = -0x80_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layout {
	Single,
	One,
	Many,
	Mixed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Event {
	codec: FourCC,
	id: u8,
	time: i32,
	payload: &'static [u8],
}

struct Model {
	is_video: bool,
	/// The packet type on the wire.
	code: u8,
	layout: Layout,
}

/// The body the specification asks for, or why there is none.
struct Reference {
	records: Vec<Event>,
	wire: Vec<u8>,
	/// Where each record ends.
	ends: Vec<usize>,
	error: Option<Error>,
}

impl Model {
	/// Only video CodedFrames carry composition times.
	fn has_times(&self) -> bool {
		self.is_video && self.code == 1
	}

	fn is_many(&self) -> bool {
		matches!(self.layout, Layout::Many | Layout::Mixed)
	}

	fn append(&self, event: Event, it: &mut Reference) {
		let is_first = it.records.is_empty();
		it.records.push(event);
		let is_timed = self.has_times() && [FourCC::AVC1, FourCC::HVC1, FourCC::VVC1].contains(&event.codec);
		let range = if is_timed { LEAST..=MOST } else { 0..=0 };
		if !range.contains(&event.time) {
			it.error = it.error.or(Some(Error::CompositionTime));
			return;
		}
		let (high, outer) = if self.is_video { (0x90, 6) } else { (0x90, 5) };
		let mode = match self.layout {
			Layout::Single => None,
			Layout::One => Some(0),
			Layout::Many => Some(0x10),
			Layout::Mixed => Some(0x20),
		};
		if is_first {
			match mode {
				None => it.wire.push(high | self.code),
				Some(mode) => it.wire.extend([high | outer, mode | self.code]),
			}
		}
		if is_first || self.layout == Layout::Mixed {
			it.wire.extend(event.codec.0);
		}
		if mode.is_some() {
			it.wire.push(event.id);
		}
		let mut data = Vec::<u8>::new();
		if is_timed {
			data.extend(&event.time.to_be_bytes()[1..]);
		}
		data.extend(event.payload);
		if self.is_many() {
			it.wire.extend(&u32::try_from(data.len()).unwrap().to_be_bytes()[1..]);
		}
		it.wire.extend(data);
		it.ends.push(it.wire.len());
	}

	/// Lay the records out as either list of the public API, whose payloads `data` makes.
	fn with_tracks<R, D: Copy>(
		&self,
		records: &[Event],
		data: impl Fn(&Event) -> D,
		run: impl FnOnce(Layout, &[Track<D>], &[CodecTrack<D>]) -> R,
	) -> R {
		let shared: Vec<_> = records
			.iter()
			.map(|it| Track {
				id: it.id,
				data: data(it),
			})
			.collect();
		let mixed: Vec<_> = records
			.iter()
			.map(|it| CodecTrack {
				codec: it.codec,
				id: it.id,
				data: data(it),
			})
			.collect();
		run(self.layout, &shared, &mixed)
	}

	fn check(&self, it: &Reference, cx: &mut ReplayCx) {
		let codec = it.records[0].codec;
		/// Builds a layout for either payload type.
		macro_rules! tracks {
			($layout:expr, $shared:expr, $mixed:expr) => {
				match $layout {
					Layout::Single => Tracks::Single {
						codec,
						data: $shared[0].data,
					},
					Layout::One => Tracks::OneTrack {
						codec,
						id: $shared[0].id,
						data: $shared[0].data,
					},
					Layout::Many => Tracks::ManyTracks {
						codec,
						tracks: TrackList::new($shared).unwrap(),
					},
					Layout::Mixed => Tracks::ManyCodecs {
						tracks: TrackList::new($mixed).unwrap(),
					},
				}
			};
		}
		if self.has_times() {
			let frame = |it: &Event| CodedFrame {
				composition_time: it.time,
				payload: it.payload,
			};
			self.with_tracks(&it.records, frame, |layout, shared, mixed| {
				let message = VideoMessage::Enhanced(VideoPacket::CodedFrames {
					frame_type: FrameType::KeyFrame,
					tracks: tracks!(layout, shared, mixed),
				});
				self.compare(message, VideoMessage::encode, VideoMessage::parse, it, cx);
			});
			return;
		}
		self.with_tracks(
			&it.records,
			|it| it.payload,
			|layout, shared, mixed| {
				let tracks = tracks!(layout, shared, mixed);
				let frame_type = FrameType::KeyFrame;
				if self.is_video {
					let message = VideoMessage::Enhanced(match self.code {
						0 => VideoPacket::SequenceStart { frame_type, tracks },
						2 => VideoPacket::SequenceEnd { frame_type, tracks },
						3 => VideoPacket::CodedFramesX { frame_type, tracks },
						4 => VideoPacket::Metadata {
							frame_type: MetadataFrameType::try_from(1).unwrap(),
							tracks,
						},
						5 => VideoPacket::Mpeg2TsSequenceStart { frame_type, tracks },
						_ => unreachable!(),
					});
					self.compare(message, VideoMessage::encode, VideoMessage::parse, it, cx);
				} else {
					let message = AudioMessage::Enhanced(match self.code {
						0 => AudioPacket::SequenceStart(tracks),
						1 => AudioPacket::CodedFrames(tracks),
						2 => AudioPacket::SequenceEnd(tracks),
						4 => AudioPacket::MultichannelConfig(tracks),
						_ => unreachable!(),
					});
					self.compare(message, AudioMessage::encode, AudioMessage::parse, it, cx);
				}
			},
		);
	}

	fn compare<'a, M: Copy + PartialEq>(
		&self,
		message: M,
		encode: fn(M) -> Result<Vec<u8>, Error>,
		parse: fn(&'a [u8]) -> Result<M, Error>,
		it: &'a Reference,
		cx: &mut ReplayCx,
	) {
		if let Some(error) = it.error {
			cx.require(encode(message) == Err(error), "the writer refuses the record");
			return;
		}
		cx.require(
			encode(message).as_ref() == Ok(&it.wire),
			"the bytes match the reference",
		);
		cx.require(parse(&it.wire) == Ok(message), "the message reads back");
		for end in 0..it.wire.len() {
			match parse(&it.wire[..end]) {
				// Without a size a payload may end anywhere, and a list may end after any record.
				Ok(short) if !self.is_many() || it.ends.contains(&end) => {
					cx.require(
						encode(short).as_deref() == Ok(&it.wire[..end]),
						"a prefix reads as itself",
					);
				}
				Ok(_) => cx.require(false, "a cut record is refused"),
				Err(error) => {
					cx.require(error == Error::Short, "a cut message is short");
					cx.require(!it.ends.contains(&end), "whole records are enough");
				}
			}
		}
	}
}

impl History for Model {
	type Event = Event;
	type Observation = Reference;

	fn events(&self, _: &[Event], it: &Reference, out: &mut Vec<Event>) {
		if it.error.is_some() || (!self.is_many() && !it.records.is_empty()) {
			return;
		}
		let times: &[i32] = match self.has_times() {
			true => &[0, -1, MOST, LEAST, MOST + 1, LEAST - 1],
			false => &[0],
		};
		// One codec with a composition time and one without.
		for codec in [FourCC::HVC1, FourCC::AV01] {
			// A shared codec is the first record's.
			if self.layout == Layout::Many && it.records.first().is_some_and(|first| first.codec != codec) {
				continue;
			}
			for id in if self.layout == Layout::Single { 0..1 } else { 0..2 } {
				for &time in times {
					out.extend([b"".as_slice(), b"\0xy"].map(|payload| Event {
						codec,
						id: id * 255,
						time,
						payload,
					}));
				}
			}
		}
	}

	fn replay(&self, history: &[Event], cx: &mut ReplayCx) -> Result<Reference, Disabled> {
		let mut it = Reference {
			records: Vec::new(),
			wire: Vec::new(),
			ends: Vec::new(),
			error: None,
		};
		for &event in history {
			if it.error.is_some() {
				return Err(Disabled);
			}
			self.append(event, &mut it);
		}
		// Every shorter history is replayed too.
		if !it.records.is_empty() {
			self.check(&it, cx);
		}
		Ok(it)
	}

	fn quiet(&self, it: &Reference) -> Result<(), &'static str> {
		(!it.records.is_empty()).then_some(()).ok_or("Stuck")
	}
}

fn check(is_video: bool, code: u8) {
	for layout in [Layout::Single, Layout::One, Layout::Many, Layout::Mixed] {
		let model = Model { is_video, code, layout };
		let (is_many, has_times) = (model.is_many(), model.has_times());
		// Times multiply the records by six.
		let depth = match (is_many, has_times) {
			(false, _) => 1,
			(true, true) => 2,
			(true, false) => 3,
		};
		let mut history = klaw::history(model)
			.up_to(depth)
			.cover("a whole message", move |_, it| {
				it.error.is_none() && it.records.len() == depth
			});
		if has_times {
			history = history.cover("refused", |_, it| it.error == Some(Error::CompositionTime));
		}
		println!(
			"video {is_video} {code} {layout:?}: {:?}",
			history.check().unwrap().stats
		);
	}
}

#[test]
fn audio_records() {
	for code in [0, 1, 2, 4] {
		check(false, code);
	}
}

#[test]
fn video_records() {
	for code in [0, 2, 3, 4, 5] {
		check(true, code);
	}
}

#[test]
fn timed_video_records() {
	check(true, 1);
}
