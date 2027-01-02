use crate::{Error, Fragment, Init, Result, api};

/// A resolved sample. Times are ticks of this track's media timescale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Sample {
	/// Track ID from tfhd.
	pub id: u32,
	/// One-based index in the track's sample descriptions.
	pub description: u32,
	/// Ticks per second, absent for standalone fragments without an init.
	pub timescale: Option<u32>,
	/// Original decode time.
	pub dts: u64,
	/// Original presentation time.
	pub pts: u64,
	/// PTS adjusted for edits. None indicates pre-roll before the first edit.
	pub presentation: Option<u64>,
	/// PTS minus DTS.
	pub composition: i64,
	/// Unknown when the source did not provide a duration.
	pub duration: Option<u32>,
	/// Number of bytes between Start and End.
	pub size: u32,
	/// ISO sample flags after applying all overrides.
	pub flags: u32,
	/// Neither marked non-sync nor dependent on other samples.
	pub sync: bool,
}

impl From<api::Stamp> for Sample {
	fn from(s: api::Stamp) -> Self {
		let v = s.value;
		Self {
			id: s.id,
			description: s.description,
			timescale: (s.timescale != 0).then_some(s.timescale),
			dts: s.dts,
			pts: v.pts,
			presentation: s.presentation,
			composition: v.composition,
			duration: (v.duration != 0).then_some(v.duration),
			size: v.size,
			flags: v.flags,
			sync: v.sync,
		}
	}
}

/// Events in wire order. Metadata borrows the demuxer and data borrows the input.
#[derive(Debug)]
#[non_exhaustive]
pub enum Event<'a> {
	/// A replacement initialization segment. Subsequent samples use its defaults.
	Init(Init<'a>),
	/// A complete moof header. Sample ranges are checked at the mdat header.
	Fragment(Fragment<'a>),
	/// First bytes of a sample are available.
	Start(Sample),
	/// A nonempty contiguous slice of the current sample.
	Data(&'a [u8]),
	/// Exactly the announced sample size has been delivered.
	End,
}

/// Forward-only fMP4 reader. Keeps a bounded metadata box, one cursor per
/// nonempty run and track defaults. No media survives a call to push.
/// After any error all calls return [Error::State].
pub struct Demux {
	// A callback can unwind, and metadata inspection can reject a raw Stream event.
	stream: Option<api::Stream>,
}

impl Default for Demux {
	fn default() -> Self {
		Self::new()
	}
}

impl Demux {
	/// Read an init followed by fragments, or self-contained fragments alone.
	pub fn new() -> Self {
		Self::with_limits(super::Limits {
			metadata: 2 * 1024 * 1024,
			samples: 131_072,
			media: u64::MAX,
		})
	}

	/// Read with explicit metadata, sample-count and media limits.
	pub fn with_limits(limits: super::Limits) -> Self {
		Self {
			stream: Some(api::Stream::new(limits.into(), false)),
		}
	}

	/// Read standalone fragments with recoverable decode timing.
	///
	/// Supply any track defaults with [Self::set_defaults]. Initialization
	/// segments and absolute file offsets are refused. Each selected track
	/// fragment must contain nonempty samples and each sample except its
	/// last must have a duration, including across run boundaries. Validation
	/// precedes the first sample event for the fragment.
	pub fn standalone(limits: super::Limits) -> Self {
		Self {
			stream: Some(api::Stream::new(limits.into(), true)),
		}
	}

	/// Supply one track's `trex` defaults when reading standalone fragments.
	/// This avoids synthesizing an initialization segment for callers that
	/// already retain the defaults. Once defaults are supplied, only tracks
	/// with supplied defaults are emitted.
	pub fn set_defaults(&mut self, defaults: crate::Defaults) -> Result<()> {
		let mut inner = self.stream.take().ok_or(Error::State)?;
		inner.set_defaults(defaults.into()).map_err(Error::fault)?;
		self.stream = Some(inner);
		Ok(())
	}

	/// Accept any split, including inside headers and samples. Earlier events
	/// may already have been delivered on error.
	pub fn push(&mut self, mut input: &[u8], mut emit: impl FnMut(Event<'_>)) -> Result<()> {
		let mut inner = self.stream.take().ok_or(Error::State)?;
		while !input.is_empty() {
			let (used, signal) = inner.step(input).map_err(Error::fault)?;
			let (bytes, rest) = input.split_at_checked(used).ok_or(Error::Eof)?;
			input = rest;
			match signal {
				api::Signal::More => {}
				api::Signal::Init => emit(Event::Init(Init::from_body(inner.metadata())?)),
				api::Signal::Fragment => emit(Event::Fragment(Fragment::from_body(inner.metadata())?)),
				api::Signal::Data(first, end) => {
					if let Some(stamp) = first {
						emit(Event::Start(stamp.into()));
					}
					emit(Event::Data(bytes));
					if end {
						emit(Event::End);
					}
				}
			}
		}
		self.stream = Some(inner);
		Ok(())
	}

	/// Signal EOF. Reject a partial header, body, pending fragment or sample.
	///
	/// ```compile_fail,E0382
	/// # use kodecs_mp4::fmp4::Demux;
	/// let mut reader = Demux::new();
	/// reader.finish().unwrap();
	/// reader.push(b"more", |_| {}).unwrap();
	/// ```
	pub fn finish(self) -> Result<()> {
		self.stream.ok_or(Error::State)?.finish().map_err(Error::fault)
	}
}
