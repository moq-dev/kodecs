//! Every bounded sequence of boxes through [`Demux`] and [`Stream`], valid and not, and every way to
//! split one stream into three.

use super::*;
use klaw::{Disabled, History, ReplayCx};
use kodecs_mp4::{
	Defaults,
	fmp4::{Demux, Event as Output, Signal, Stream},
};

/// What the caller's own defaults give each sample.
const SUPPLIED: u32 = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	/// An `ftyp` and a `moov`.
	Init,
	/// A `moof` listing two samples, which take the track's default duration.
	Moof,
	/// The `mdat` those lie in.
	Mdat,
	/// An `mdat` a byte short of them.
	ShortMdat,
	/// A box the reader skips.
	Free,
	/// A box smaller than its own header.
	Malformed,
	/// The stream ends inside this box.
	Cut(Part),
	/// The caller supplies the track's defaults.
	Defaults,
	/// The caller supplies defaults without a track.
	BadDefaults,
}

/// Where the stream ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
	Header,
	Moof,
	/// Between the bytes of the first sample.
	Mdat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sample {
	dts: u64,
	duration: Option<u32>,
	timescale: Option<u32>,
}

/// What came out, with each sample's bytes joined.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Seen {
	Init,
	Fragment,
	Sample(Sample, Vec<u8>),
}

/// The track's defaults: none, the `trex` of an init, or the caller's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Known {
	Nothing,
	Init,
	Supplied,
}

struct Reference {
	known: Known,
	/// The start of the fragment whose `mdat` is due.
	pending: Option<u64>,
	/// Whether another box lies between the two, where the `moof` says its samples start.
	displaced: bool,
	/// The start of the next fragment.
	at: u64,
	fragments: usize,
	seen: Vec<Seen>,
	/// The bytes of a sample whose end never came.
	partial: bool,
	is_cut: bool,
	error: Option<Error>,
}

impl Reference {
	fn duration(&self) -> u32 {
		match self.known {
			Known::Nothing => 0,
			Known::Init => TICKS,
			Known::Supplied => SUPPLIED,
		}
	}

	fn is_over(&self) -> bool {
		self.error.is_some() || self.is_cut
	}
}

const FIRST: &[u8] = b"ab";
const SECOND: &[u8] = b"cde";

struct Model {
	/// Whether the reader refuses inits, and fragments it cannot time.
	standalone: bool,
	width: usize,
}

/// Collects one reader's output.
#[derive(Default)]
struct Log {
	seen: Vec<Seen>,
	current: Option<(Sample, Vec<u8>)>,
}

impl Log {
	fn start(&mut self, sample: kodecs_mp4::fmp4::Sample) {
		assert!(self.current.is_none(), "a sample inside another");
		let kept = Sample {
			dts: sample.dts,
			duration: sample.duration,
			timescale: sample.timescale,
		};
		self.current = Some((kept, Vec::new()));
	}

	fn data(&mut self, bytes: &[u8]) {
		assert!(!bytes.is_empty());
		self.current.as_mut().unwrap().1.extend(bytes);
	}

	fn end(&mut self) {
		let (sample, data) = self.current.take().unwrap();
		self.seen.push(Seen::Sample(sample, data));
	}
}

/// The two readers, given the same chunks.
struct Readers {
	demux: Demux,
	/// There is no standalone [`Stream`].
	stream: Option<Stream>,
	logs: [Log; 2],
	/// Whether both returned the same so far.
	agree: bool,
}

impl Readers {
	fn new(standalone: bool) -> Self {
		Self {
			demux: match standalone {
				true => Demux::standalone(LIMITS),
				false => Demux::with_limits(LIMITS),
			},
			stream: (!standalone).then(|| Stream::new(LIMITS)),
			logs: Default::default(),
			agree: true,
		}
	}

	fn push(&mut self, chunk: &[u8]) -> Result<(), Error> {
		let [log, other] = &mut self.logs;
		let result = self.demux.push(chunk, |output| match output {
			Output::Init(_) => log.seen.push(Seen::Init),
			Output::Fragment(_) => log.seen.push(Seen::Fragment),
			Output::Start(sample) => log.start(sample),
			Output::Data(bytes) => log.data(bytes),
			Output::End => log.end(),
			_ => unreachable!(),
		});
		if let Some(stream) = &mut self.stream {
			self.agree &= step(stream, chunk, other) == result;
		}
		result
	}

	fn set_defaults(&mut self, defaults: Defaults) -> Result<(), Error> {
		let result = self.demux.set_defaults(defaults);
		if let Some(stream) = &mut self.stream {
			self.agree &= stream.set_defaults(defaults) == result;
		}
		result
	}

	/// Whether both readers agreed throughout, and what they finish with.
	fn finish(self) -> (bool, Result<(), Error>) {
		let result = self.demux.finish();
		if let Some(stream) = self.stream {
			return (self.agree && stream.finish() == result, result);
		}
		(self.agree, result)
	}
}

fn step(stream: &mut Stream, mut input: &[u8], log: &mut Log) -> Result<(), Error> {
	while !input.is_empty() {
		let (used, signal) = stream.step(input)?;
		match signal {
			Signal::More => {}
			Signal::Init(_) => log.seen.push(Seen::Init),
			Signal::Fragment(_) => log.seen.push(Seen::Fragment),
			Signal::Data { sample, bytes, end } => {
				assert_eq!(bytes, used);
				if let Some(sample) = sample {
					log.start(sample);
				}
				log.data(&input[..used]);
				if end {
					log.end();
				}
			}
			_ => unreachable!(),
		}
		input = &input[used..];
	}
	Ok(())
}

impl Model {
	/// Follow `event` in the reference, returning the bytes it puts on the wire.
	fn advance(&self, event: Event, it: &mut Reference) -> Result<Vec<u8>, Vec<u8>> {
		let (whole, mdat) = fragment(1, it.pending.unwrap_or(it.at), &[FIRST, SECOND], None);
		let (moof, mdat) = whole.split_at(mdat);
		let fail = |it: &mut Reference, error: Error, bytes: &[u8]| {
			it.error = Some(error);
			Err(bytes.to_vec())
		};
		match event {
			Event::Init => {
				let bytes = init(1);
				if self.standalone {
					return fail(it, Error::Unsupported(FourCC::new(*b"moov")), &bytes);
				}
				if it.pending.is_some() {
					return fail(it, Error::Missing(FourCC::new(*b"mdat")), &bytes);
				}
				it.known = Known::Init;
				it.seen.push(Seen::Init);
				Ok(bytes)
			}
			Event::Moof => {
				if it.pending.is_some() {
					return fail(it, Error::Duplicate(FourCC::new(*b"moof")), moof);
				}
				it.pending = Some(it.at);
				it.displaced = false;
				it.at += 1000;
				it.fragments += 1;
				it.seen.push(Seen::Fragment);
				Ok(moof.to_vec())
			}
			Event::Mdat | Event::ShortMdat | Event::Cut(Part::Mdat) => {
				let short = boxed(b"mdat", b"abcd");
				let mdat = if event == Event::ShortMdat { &short } else { mdat };
				let Some(at) = it.pending.take() else {
					return fail(it, Error::Missing(FourCC::new(*b"moof")), mdat);
				};
				if it.displaced {
					return fail(it, Error::InvalidDataOffset, mdat);
				}
				let duration = it.duration();
				if self.standalone && duration == 0 {
					// The second sample's time is unknown.
					return fail(it, Error::MissingSampleDuration, mdat);
				}
				if event == Event::ShortMdat {
					// Refused before the sample that does fit.
					let error = Error::SampleRangeOutOfBounds {
						start: 2,
						size: 3,
						len: 4,
					};
					return fail(it, error, mdat);
				}
				if event == Event::Cut(Part::Mdat) {
					it.is_cut = true;
					it.partial = true;
					return Ok(mdat[..9].to_vec());
				}
				let mut dts = at;
				for data in [FIRST, SECOND] {
					let sample = Sample {
						dts,
						duration: (duration != 0).then_some(duration),
						timescale: (it.known == Known::Init).then_some(1000),
					};
					it.seen.push(Seen::Sample(sample, data.to_vec()));
					dts += u64::from(duration);
				}
				Ok(mdat.to_vec())
			}
			Event::Cut(part) => {
				if part == Part::Moof && it.pending.is_some() {
					return fail(it, Error::Duplicate(FourCC::new(*b"moof")), moof);
				}
				it.is_cut = true;
				Ok(moof[..if part == Part::Header { 5 } else { 20 }].to_vec())
			}
			Event::Free => {
				it.displaced = it.pending.is_some();
				Ok(boxed(b"free", b"xyz"))
			}
			Event::Malformed => {
				let bytes = [&7u32.to_be_bytes()[..], b"free"].concat();
				fail(it, Error::Invalid(FourCC::new(*b"free")), &bytes)
			}
			Event::Defaults | Event::BadDefaults => unreachable!("not bytes"),
		}
	}
}

impl History for Model {
	type Event = Event;
	type Observation = Reference;

	fn events(&self, _: &[Event], it: &Reference, out: &mut Vec<Event>) {
		if it.is_over() {
			return;
		}
		out.extend([Event::Init, Event::Moof, Event::Mdat, Event::ShortMdat, Event::Free]);
		out.extend([Event::Malformed, Event::Defaults, Event::BadDefaults]);
		out.extend([Part::Header, Part::Moof, Part::Mdat].map(Event::Cut));
	}

	fn replay(&self, history: &[Event], cx: &mut ReplayCx) -> Result<Reference, Disabled> {
		let mut readers = Readers::new(self.standalone);
		let mut it = Reference {
			known: Known::Nothing,
			pending: None,
			displaced: false,
			at: 0,
			fragments: 0,
			seen: Vec::new(),
			partial: false,
			is_cut: false,
			error: None,
		};
		for &event in history {
			if it.is_over() {
				return Err(Disabled);
			}
			let result = match event {
				Event::Defaults | Event::BadDefaults => {
					let defaults = Defaults {
						id: u32::from(event == Event::Defaults),
						description: None,
						duration: Some(SUPPLIED),
						size: None,
						flags: None,
					};
					it.known = Known::Supplied;
					if event == Event::BadDefaults {
						it.error = Some(Error::Invalid(FourCC::new(*b"tfhd")));
					}
					readers.set_defaults(defaults)
				}
				_ => {
					let (Ok(bytes) | Err(bytes)) = self.advance(event, &mut it);
					bytes.chunks(self.width).try_for_each(|chunk| readers.push(chunk))
				}
			};
			cx.require(result.err() == it.error, "the error matches the reference");
			let count = if self.standalone { 1 } else { 2 };
			for log in &readers.logs[..count] {
				cx.require(log.seen == it.seen, "the events match the reference");
				cx.require(log.current.is_some() == it.partial, "every sample started ends");
			}
		}
		if it.error.is_some() {
			let defaults = Defaults {
				id: 1,
				description: None,
				duration: None,
				size: None,
				flags: None,
			};
			cx.require(readers.push(b"x") == Err(POISONED), "poisoned push");
			cx.require(readers.demux.push(b"", |_| {}) == Err(POISONED), "poisoned empty push");
			cx.require(readers.set_defaults(defaults) == Err(POISONED), "poisoned set_defaults");
			cx.require(readers.finish() == (true, Err(POISONED)), "poisoned finish");
			return Ok(it);
		}
		let is_empty = self.standalone && it.fragments == 0;
		let is_complete = !it.is_cut && it.pending.is_none() && !is_empty;
		let (agree, finished) = readers.finish();
		cx.require(agree, "both readers agree");
		cx.require(finished.is_ok() == is_complete, "finish accepts only a complete stream");
		Ok(it)
	}

	fn quiet(&self, it: &Reference) -> Result<(), &'static str> {
		it.is_over().then_some(()).ok_or("Stuck")
	}
}

fn check(standalone: bool, width: usize, depth: usize) {
	let started = std::time::Instant::now();
	let stats = klaw::history(Model { standalone, width })
		.up_to(depth)
		.cover("two fragments", |_, it| {
			it.fragments == 2 && it.pending.is_none() && !it.is_over()
		})
		.cover("supplied defaults time samples", |_, it| {
			it.known == Known::Supplied && it.seen.iter().any(|seen| matches!(seen, Seen::Sample(..)))
		})
		.cover_quiet("cut", |_, it| it.partial)
		.cover_quiet("poisoned", |_, it| it.error.is_some())
		.check()
		.unwrap()
		.stats;
	println!(
		"standalone {standalone} by {width}: {stats:?} in {:?}",
		started.elapsed()
	);
}

#[test]
fn boxes() {
	check(false, usize::MAX, 6);
}

/// Every box arrives a byte at a time.
#[test]
fn boxes_by_the_byte() {
	check(false, 1, 5);
}

#[test]
fn standalone_fragments() {
	check(true, 7, 6);
}

/// Every split of one stream into up to three chunks, each history the lengths of all but the last.
struct Splits {
	file: Vec<u8>,
	seen: Vec<Seen>,
}

impl History for Splits {
	type Event = usize;
	type Observation = usize;

	fn events(&self, _: &[usize], at: &usize, out: &mut Vec<usize>) {
		out.extend(1..self.file.len() - at);
	}

	fn replay(&self, history: &[usize], cx: &mut ReplayCx) -> Result<usize, Disabled> {
		let mut readers = Readers::new(false);
		let mut at = 0;
		for &length in history {
			cx.require(readers.push(&self.file[at..at + length]).is_ok(), "a split is accepted");
			at += length;
		}
		cx.require(readers.push(&self.file[at..]).is_ok(), "the rest is accepted");
		for log in &readers.logs {
			cx.require(
				log.seen == self.seen && log.current.is_none(),
				"a split changes nothing",
			);
		}
		cx.require(readers.finish() == (true, Ok(())), "the stream is complete");
		Ok(at)
	}

	fn quiet(&self, _: &usize) -> Result<(), &'static str> {
		Ok(())
	}
}

#[test]
fn any_split_reads_the_same() {
	let (first, _) = fragment(1, 0, &[FIRST, SECOND], Some(TICKS));
	let (second, _) = fragment(1, 20, &[b"f"], Some(TICKS));
	let file = [first, boxed(b"free", b"x"), second].concat();
	let sample = |dts, data: &[u8]| {
		let sample = Sample {
			dts,
			duration: Some(TICKS),
			timescale: None,
		};
		Seen::Sample(sample, data.to_vec())
	};
	let seen = vec![
		Seen::Fragment,
		sample(0, FIRST),
		sample(10, SECOND),
		Seen::Fragment,
		sample(20, b"f"),
	];
	let length = file.len();
	let stats = klaw::history(Splits { file, seen }).up_to(2).check().unwrap().stats;
	assert_eq!(stats.distinct, 1 + (length - 1) + (length - 1) * (length - 2) / 2);
	println!("splits: {stats:?}");
}
