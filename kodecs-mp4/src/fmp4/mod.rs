//! Streaming fragmented MP4. All times are integral media ticks.
//! Feed arbitrary byte slices to [Demux::push], then call [Demux::finish]
//! to distinguish a complete stream from a truncated header or sample.
#![forbid(unsafe_code)]
#![cfg_attr(
	not(test),
	deny(
		clippy::unwrap_used,
		clippy::expect_used,
		clippy::panic,
		clippy::indexing_slicing,
		clippy::arithmetic_side_effects
	)
)]

use crate::{Error, Result, api};
mod demux;
pub use demux::{Demux, Event, Sample};
mod init;
pub mod text;
pub use init::{Brands, InitTrack, TrackKind};

/// Signals from the proven forward-only engine. `Data` reports a contiguous
/// media span in the input passed to [`Stream::step`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Signal<'a> {
	/// Continue with the next input bytes.
	More,
	/// The complete `moov` body, borrowed from the stream.
	Init(&'a [u8]),
	/// The complete `moof` body, borrowed from the stream.
	Fragment(&'a [u8]),
	/// Bytes from exactly one sample.
	Data {
		/// Metadata on the first span of the sample.
		sample: Option<Sample>,
		/// Number of sample bytes consumed.
		bytes: usize,
		/// Whether this span completes the sample.
		end: bool,
	},
}

/// Proven forward-only engine for transport code that wants explicit byte
/// counts instead of callback events. After any error all calls return [Error::State].
pub struct Stream {
	inner: api::Stream,
}

impl Stream {
	/// Start reading with explicit limits.
	pub fn new(limits: Limits) -> Self {
		Self {
			inner: api::Stream::new(limits.into(), false),
		}
	}

	/// Supply one track's `trex` defaults when reading standalone fragments.
	/// Once defaults are supplied, only tracks with supplied defaults are emitted.
	pub fn set_defaults(&mut self, defaults: crate::Defaults) -> Result<()> {
		self.inner.set_defaults(defaults.into()).map_err(Error::fault)
	}

	/// Consume a prefix of nonempty input. Inspect any borrowed metadata before
	/// stepping again. Pass the unconsumed suffix back on the next call.
	///
	/// ```compile_fail,E0499
	/// # use kodecs_mp4::fmp4::{Signal, Stream};
	/// # fn read(stream: &mut Stream, input: &[u8]) {
	/// if let (_, Signal::Init(body)) = stream.step(input).unwrap() {
	///     stream.step(input).unwrap();
	///     println!("{body:?}");
	/// }
	/// # }
	/// ```
	pub fn step(&mut self, input: &[u8]) -> Result<(usize, Signal<'_>)> {
		let (used, signal) = self.inner.step(input).map_err(Error::fault)?;
		let signal = match signal {
			api::Signal::More => Signal::More,
			api::Signal::Init => Signal::Init(self.inner.metadata()),
			api::Signal::Fragment => Signal::Fragment(self.inner.metadata()),
			api::Signal::Data(stamp, end) => Signal::Data {
				sample: stamp.map(Into::into),
				bytes: used,
				end,
			},
		};
		Ok((used, signal))
	}

	/// Reject any partial box or sample at end of input.
	///
	/// ```compile_fail,E0382
	/// # use kodecs_mp4::fmp4::Stream;
	/// # fn read(mut stream: Stream) {
	/// stream.finish().unwrap();
	/// stream.step(b"more").unwrap();
	/// # }
	/// ```
	pub fn finish(self) -> Result<()> {
		self.inner.finish().map_err(Error::fault)
	}
}

/// Per-box and per-fragment budgets used in both directions.
/// These bound encoded bytes, excluding box headers. Media bytes stream directly.
///
/// [`mp4::Indexer::with_limits`](crate::mp4::Indexer::with_limits) counts `metadata` and `samples`
/// over a whole file instead, so a recording's limits per fragment are too small for its index.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
	/// Largest metadata box body in bytes.
	pub metadata: usize,
	/// Largest number of samples across all runs of a fragment.
	pub samples: u64,
	/// Largest mdat body in bytes.
	pub media: u64,
}

impl From<Limits> for api::Limits {
	fn from(l: Limits) -> Self {
		Self {
			metadata: l.metadata as u64,
			samples: l.samples,
			media: l.media,
		}
	}
}

impl From<crate::Defaults> for api::Defaults {
	fn from(d: crate::Defaults) -> Self {
		Self {
			id: d.id,
			description: d.description,
			duration: d.duration,
			size: d.size,
			flags: d.flags,
			base: None,
			moof_relative: false,
			empty: false,
		}
	}
}

/// A sample in decode order. Durations and composition offsets must each
/// have uniform presence across a run. An omitted column inherits its track default.
#[derive(Clone, Copy, Debug)]
pub struct Input<'a> {
	/// Bytes to forward unchanged. Their length determines the sample size.
	pub data: &'a [u8],
	/// Duration in media ticks.
	pub duration: Option<u32>,
	/// PTS minus DTS in media ticks.
	pub composition: Option<i64>,
}

impl<'a> Input<'a> {
	/// Use explicit duration and composition offset. Sample flags and sizes are
	/// configured on the enclosing [`Run`].
	pub fn new(data: &'a [u8], duration: u32, composition: i64) -> Self {
		Self {
			data,
			duration: Some(duration),
			composition: Some(composition),
		}
	}
}

/// ISO sample flag overrides for a whole `trun`. Only one mode can be used.
///
/// ```compile_fail,E0560
/// # use kodecs_mp4::fmp4::{Input, Run, RunFlags};
/// let run = Run::new(1, 1, 0, RunFlags::First(1));
/// let sample = Input { flags: 2, ..Input::new(b"x", 1, 0) };
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunFlags<'a> {
	/// Use track defaults for every sample.
	Inherited,
	/// Override the first sample only. Requires at least one sample.
	First(u32),
	/// One flag word per sample, in decode order.
	PerSample(&'a [u32]),
}

/// Configuration for a single-track fragment (one traf and trun).
#[derive(Clone, Copy, Debug)]
pub struct Run<'a> {
	/// Track ID and overrides. Absent fields are omitted so an initialization
	/// segment's `trex` defaults remain active.
	pub defaults: crate::Defaults,
	/// Sequence number to write to mfhd.
	pub sequence: u32,
	/// Base decode time to write to tfdt.
	pub decode_time: u64,
	/// Override track flags for the first sample or for every sample.
	pub flags: RunFlags<'a>,
	/// Write a size per sample. When false, every slice must match `defaults.size`.
	pub explicit_sizes: bool,
}

impl<'a> Run<'a> {
	/// Create a run with an explicit flag mode and per-sample sizes.
	pub fn new(id: u32, sequence: u32, decode_time: u64, flags: RunFlags<'a>) -> Self {
		Self {
			defaults: crate::Defaults {
				id,
				description: None,
				duration: None,
				size: None,
				flags: None,
			},
			sequence,
			decode_time,
			flags,
			explicit_sizes: true,
		}
	}
}

/// Writes initialization segments and fragments. No sample data is retained.
pub struct Mux {
	limits: Limits,
}

impl Mux {
	/// Use the same limits as the consumer.
	pub fn new(limits: Limits) -> Self {
		Self { limits }
	}

	/// Validate the entire run before calling the sink. The first slice
	/// contains moof and the mdat header. Each subsequent slice is exactly
	/// one input sample. Returns the next DTS, excluding any unknown duration.
	/// An empty slice writes a duration-is-empty fragment. A per-sample
	/// flags column must have exactly as many entries as `samples`.
	pub fn fragment(&self, run: Run<'_>, samples: &[Input<'_>], mut emit: impl FnMut(&[u8])) -> Result<u64> {
		let (first_flags, per_sample) = match run.flags {
			RunFlags::Inherited => (None, None),
			RunFlags::First(flags) => (Some(flags), None),
			RunFlags::PerSample(flags) => (None, Some(flags)),
		};
		api::check_run(samples.len(), per_sample, self.limits.into()).map_err(Error::fault)?;
		let info = api::Run {
			explicit_sizes: run.explicit_sizes,
			id: run.defaults.id,
			sequence: run.sequence,
			base: run.decode_time,
			first_flags,
			defaults: run.defaults.into(),
		};
		let row = |entry: &Input<'_>| api::Row {
			bytes: entry.data.len(),
			duration: entry.duration.unwrap_or_default(),
			composition: entry.composition.unwrap_or_default(),
			has_duration: entry.duration.is_some(),
			has_composition: entry.composition.is_some(),
		};
		let single;
		let mut rows = Vec::new();
		let metadata = match samples {
			[entry] => {
				single = [row(entry)];
				single.as_slice()
			}
			_ => {
				rows.try_reserve_exact(samples.len()).map_err(|_| Error::OutOfMemory)?;
				rows.extend(samples.iter().map(row));
				rows.as_slice()
			}
		};
		let written = api::fragment(info, metadata, per_sample, self.limits.into()).map_err(Error::fault)?;
		emit(&written.header);
		for entry in samples {
			emit(entry.data);
		}
		Ok(written.next_dts)
	}
}
