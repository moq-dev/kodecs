//! Host-testable sans-IO state shared by the Android encoder and decoder.
//!
//! A caller drives the Android shell with short native waits and feeds each
//! result to [`Stall::waited`]. Counting those waits, instead of wall-clock
//! time, avoids false timeouts after a suspended or descheduled thread.

use std::collections::VecDeque;
use std::time::Duration;

use bytes::{BufMut, Bytes, BytesMut};
use kodecs_h264::NaluType;

use crate::{Codec, EncodedFrame, Error, Timestamp};

/// Silence after which a codec is considered stuck.
pub(crate) const STUCK: Duration = Duration::from_secs(10);

/// Result of one codec drain attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Drained {
	/// The codec had no output for this wait.
	Nothing,
	/// The codec returned output and may have more queued.
	Output,
	/// The codec reported end of stream.
	Ended,
}

/// Accumulates codec silence by native wait slices.
#[derive(Clone, Debug)]
pub(crate) struct Stall {
	limit: Duration,
	silent: Duration,
}

impl Stall {
	/// Starts a silence budget. A zero limit is immediately stuck.
	pub(crate) const fn new(limit: Duration) -> Self {
		Self {
			limit,
			silent: Duration::ZERO,
		}
	}

	/// Records one native wait. Output resets the silence budget.
	pub(crate) fn waited(&mut self, wait: Duration, found: Drained) {
		self.silent = match found {
			Drained::Output => Duration::ZERO,
			Drained::Nothing | Drained::Ended => self.silent.saturating_add(wait),
		};
	}

	/// Whether accumulated silence reached the configured limit.
	pub(crate) fn stuck(&self) -> bool {
		self.silent >= self.limit
	}
}

/// Tracks one requested cut and retries it once when the codec misses it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Keyframe {
	/// No keyframe request is outstanding.
	#[default]
	Idle,
	/// A request is in flight for `cut`, sent at `requested`.
	Waiting {
		/// The first sample time that must be an IDR.
		cut: i64,
		/// The sample time on which the request was sent.
		requested: i64,
	},
	/// The requested cut was missed and the next input must request it again.
	Retry {
		/// The cut sample time to preserve on retry.
		cut: i64,
	},
}

impl Keyframe {
	/// Returns a new tracker when a cut should be requested for this sample.
	pub(crate) fn request(&self, cut: bool, sample_time: i64) -> Option<Self> {
		let target = match *self {
			_ if cut => sample_time,
			Self::Retry { cut } => cut,
			_ => return None,
		};
		Some(Self::Waiting {
			cut: target,
			requested: sample_time,
		})
	}

	/// Observes one output sample and updates the outstanding request.
	pub(crate) fn observe(&mut self, sample_time: i64, keyframe: bool) {
		match *self {
			Self::Waiting { cut, .. } | Self::Retry { cut } if keyframe && sample_time >= cut => *self = Self::Idle,
			Self::Waiting { cut, requested } if sample_time > requested => *self = Self::Retry { cut },
			_ => {}
		}
	}
}

/// Pairs MediaCodec sample times with caller timestamps.
#[derive(Clone, Debug, Default)]
pub(crate) struct TimestampQueue {
	/// By increasing sample time.
	pending: VecDeque<(i64, Timestamp)>,
	/// The latest sample time an output was paired with.
	newest: Option<i64>,
	last: Option<Timestamp>,
}

impl TimestampQueue {
	/// The most frames in flight. A codec holds far fewer, so the oldest beyond this
	/// is one it dropped.
	pub(crate) const LIMIT: usize = 256;
	/// How many frames may still come out behind a later one. Both standards reorder
	/// at most 16 pictures (H.264 A.3.1, H.265 A.4.2), if a device ignores the request
	/// for no B-frames, so anything older was dropped.
	pub(crate) const REORDER: usize = 16;

	/// Remembers an input frame. Sample times have to increase.
	pub(crate) fn push(&mut self, sample_time: i64, timestamp: Timestamp) {
		if self.pending.len() == Self::LIMIT {
			self.pending.pop_front();
		}
		self.pending.push_back((sample_time, timestamp));
	}

	/// Pairs an output with its echoed sample time, falling back to the oldest frame
	/// after the latest one paired, then to the last timestamp.
	pub(crate) fn take(&mut self, sample_time: i64) -> Timestamp {
		let index = self
			.pending
			.iter()
			.position(|(fed, _)| *fed == sample_time)
			.or_else(|| self.pending.iter().position(|(fed, _)| Some(*fed) > self.newest));
		if let Some((fed, timestamp)) = index.and_then(|index| self.pending.remove(index)) {
			self.newest = self.newest.max(Some(fed));
			let behind = self.pending.partition_point(|(fed, _)| Some(*fed) < self.newest);
			self.pending.drain(..behind.saturating_sub(Self::REORDER));
			self.last = Some(timestamp);
		}
		self.last.unwrap_or(Timestamp::ZERO)
	}
}

#[cfg(any(test, fuzzing))]
impl TimestampQueue {
	pub(crate) fn contains(&self, sample_time: i64) -> bool {
		self.pending.iter().any(|(fed, _)| *fed == sample_time)
	}

	pub(crate) fn len(&self) -> usize {
		self.pending.len()
	}
}

/// A NAL unit as far as parameter sets are concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unit {
	/// An access unit delimiter, which only ever comes first.
	Delimiter,
	/// A parameter set, by its index in [`SETS`].
	Set(usize),
	Other,
}

/// The kinds of parameter set, each of which may refer to those before it: VPS (H.265
/// only), SPS, and PPS.
const SETS: usize = 3;

/// The kinds a decoder needs before a keyframe.
fn required(codec: Codec) -> std::ops::Range<usize> {
	match codec {
		Codec::H264 => 1..SETS,
		Codec::H265 => 0..SETS,
	}
}

/// Visits each NAL unit of an Annex B stream, with where it ends.
fn visit(codec: Codec, stream: &[u8], mut each: impl FnMut(Unit, &[u8], usize)) -> Result<(), Error> {
	let malformed =
		|error: &dyn std::fmt::Display| Error::Codec(format!("MediaCodec produced a bad Annex B stream: {error}"));
	match codec {
		Codec::H264 => {
			let mut rest = stream;
			while let Some(nal) = kodecs_h264::Nalu::next(&mut rest, stream.len()).map_err(|error| malformed(&error))? {
				let unit = match nal.header.type_ {
					NaluType::AuDelimiter => Unit::Delimiter,
					NaluType::Sps => Unit::Set(1),
					NaluType::Pps => Unit::Set(2),
					_ => Unit::Other,
				};
				each(unit, nal.raw, stream.len() - rest.len());
			}
		}
		Codec::H265 => {
			let mut units = kodecs_h265::Units::new(stream);
			while let Some(nal) = units.next(stream.len()).map_err(|error| malformed(&error))? {
				let unit = match nal.kind() {
					35 => Unit::Delimiter,
					kind @ 32..=34 => Unit::Set(usize::from(kind - 32)),
					_ => Unit::Other,
				};
				each(unit, nal.data(), stream.len() - units.left());
			}
		}
	}
	Ok(())
}

/// Whether an access unit carries every parameter set a decoder needs to start at it.
#[cfg(any(test, fuzzing))]
pub(crate) fn has_parameter_sets(codec: Codec, unit: &[u8]) -> bool {
	let mut found = [false; SETS];
	visit(codec, unit, |unit, _, _| {
		if let Unit::Set(kind) = unit {
			found[kind] = true;
		}
	})
	.is_ok_and(|()| !found[required(codec)].contains(&false))
}

/// The parameter sets a codec is using, from its config buffers and its keyframes.
#[derive(Clone, Debug, Default)]
struct ParameterSets {
	/// The sets of each kind, in the order they came.
	kinds: [Vec<Bytes>; SETS],
	/// Kinds that a picture has come since, whose next set replaces them.
	settled: [bool; SETS],
}

impl ParameterSets {
	/// Adds a set. A codec may spread its sets over any number of buffers, but those
	/// that follow a picture are for a new configuration.
	fn add(&mut self, kind: usize, set: &[u8]) {
		if std::mem::take(&mut self.settled[kind]) {
			self.kinds[kind].clear();
		}
		if !self.kinds[kind].iter().any(|known| known == set) {
			self.kinds[kind].push(Bytes::copy_from_slice(set));
		}
	}
}

/// Core state used by an Android encoder's output drain.
#[derive(Clone, Debug)]
pub(crate) struct EncoderState {
	codec: Codec,
	pub(crate) keyframe: Keyframe,
	timestamps: TimestampQueue,
	sets: ParameterSets,
}

impl EncoderState {
	/// Creates state for one codec.
	pub(crate) fn new(codec: Codec) -> Self {
		Self {
			codec,
			keyframe: Keyframe::Idle,
			timestamps: TimestampQueue::default(),
			sets: ParameterSets::default(),
		}
	}

	/// Queues an input timestamp for output pairing.
	pub(crate) fn push_timestamp(&mut self, sample_time: i64, timestamp: Timestamp) {
		self.timestamps.push(sample_time, timestamp);
	}

	/// Caches the Annex-B parameter sets of one codec-config buffer.
	pub(crate) fn add_parameter_sets(&mut self, config: &[u8]) -> Result<(), Error> {
		visit(self.codec, config, |unit, set, _| {
			if let Unit::Set(kind) = unit {
				self.sets.add(kind, set);
			}
		})
	}

	/// Turns one output into an access unit, which a decoder can start at if it is a
	/// keyframe.
	pub(crate) fn output(&mut self, sample_time: i64, keyframe: bool, unit: Bytes) -> Result<EncodedFrame, Error> {
		let timestamp = self.timestamps.take(sample_time);
		self.keyframe.observe(sample_time, keyframe);
		let data = if keyframe {
			self.with_parameter_sets(unit)?
		} else {
			unit
		};
		self.sets.settled = [true; SETS];
		Ok(EncodedFrame {
			timestamp,
			data,
			keyframe,
		})
	}

	/// Adds the cached parameter sets to a keyframe that lacks any, behind the
	/// delimiter that has to come first.
	fn with_parameter_sets(&mut self, unit: Bytes) -> Result<Bytes, Error> {
		let (mut found, mut first, mut start) = ([false; SETS], true, 0);
		visit(self.codec, &unit, |kind, set, end| {
			match kind {
				Unit::Delimiter if first => start = end,
				Unit::Set(kind) => {
					found[kind] = true;
					self.sets.add(kind, set);
				}
				_ => {}
			}
			first = false;
		})?;
		let required = required(self.codec);
		if !found[required.clone()].contains(&false) {
			return Ok(unit);
		}
		let sets = &self.sets.kinds[required];
		if sets.iter().any(Vec::is_empty) {
			return Err(Error::Codec(
				"MediaCodec produced a keyframe without its parameter sets".into(),
			));
		}

		// Zeros before the next start code belong to it, as a unit never ends in one.
		while start > 0 && unit[start - 1] == 0 {
			start -= 1;
		}
		let sets = sets.iter().flatten();
		let mut out = BytesMut::with_capacity(unit.len() + sets.clone().map(|set| set.len() + 4).sum::<usize>());
		out.put_slice(&unit[..start]);
		for set in sets {
			out.put_slice(&[0, 0, 0, 1]);
			out.put_slice(set);
		}
		out.put_slice(&unit[start..]);
		Ok(out.freeze())
	}
}

#[cfg(test)]
mod test;
