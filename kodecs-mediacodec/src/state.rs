//! Host-testable sans-IO state shared by the Android encoder and decoder.
//!
//! A caller drives the Android shell with short native waits and feeds each
//! result to [`Stall::waited`]. Counting those waits, instead of wall-clock
//! time, avoids false timeouts after a suspended or descheduled thread.

use std::collections::VecDeque;
use std::time::Duration;

use bytes::{BufMut, Bytes, BytesMut};

use crate::{Codec, EncodedFrame, Timestamp};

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
	pending: VecDeque<(i64, Timestamp)>,
	last: Option<Timestamp>,
}

impl TimestampQueue {
	/// Creates an empty queue.
	pub(crate) const fn new() -> Self {
		Self {
			pending: VecDeque::new(),
			last: None,
		}
	}

	/// Remembers an input frame in the order it was submitted.
	pub(crate) fn push(&mut self, sample_time: i64, timestamp: Timestamp) {
		self.pending.push_back((sample_time, timestamp));
	}

	/// Pairs an output with its echoed sample time, falling back to oldest-first.
	pub(crate) fn take(&mut self, sample_time: i64) -> Timestamp {
		let matched = match self.pending.iter().position(|(fed, _)| *fed == sample_time) {
			Some(index) => self.pending.remove(index),
			None => self.pending.pop_front(),
		};
		match matched {
			Some((_, timestamp)) => {
				self.last = Some(timestamp);
				timestamp
			}
			None => self.last.unwrap_or(Timestamp::ZERO),
		}
	}
}

/// Core state used by an Android encoder's output drain.
#[derive(Clone, Debug)]
pub(crate) struct EncoderState {
	codec: Codec,
	pub(crate) keyframe: Keyframe,
	timestamps: TimestampQueue,
	parameter_sets: Option<Bytes>,
}

impl EncoderState {
	/// Creates state for one codec.
	pub(crate) fn new(codec: Codec) -> Self {
		Self {
			codec,
			keyframe: Keyframe::Idle,
			timestamps: TimestampQueue::new(),
			parameter_sets: None,
		}
	}

	/// Queues an input timestamp for output pairing.
	pub(crate) fn push_timestamp(&mut self, sample_time: i64, timestamp: Timestamp) {
		self.timestamps.push(sample_time, timestamp);
	}

	/// Caches the codec-config Annex-B parameter sets.
	pub(crate) fn set_parameter_sets(&mut self, sets: Bytes) {
		self.parameter_sets = Some(sets);
	}

	/// Adds cached parameter sets to a keyframe when the device omitted them.
	pub(crate) fn output(&mut self, sample_time: i64, keyframe: bool, unit: Bytes) -> EncodedFrame {
		let timestamp = self.timestamps.take(sample_time);
		self.keyframe.observe(sample_time, keyframe);
		let data = if keyframe {
			with_parameter_sets(self.parameter_sets.as_ref(), self.codec, unit)
		} else {
			unit
		};
		EncodedFrame {
			timestamp,
			data,
			keyframe,
		}
	}
}

/// Adds cached parameter sets before a keyframe unless it already starts with one.
pub(crate) fn with_parameter_sets(sets: Option<&Bytes>, codec: Codec, unit: Bytes) -> Bytes {
	let Some(sets) = sets else { return unit };
	if opens_with_parameter_set(&unit, codec) {
		return unit;
	}
	let mut out = BytesMut::with_capacity(sets.len() + unit.len());
	out.put_slice(sets);
	out.put_slice(&unit);
	out.freeze()
}

/// Whether an Annex-B access unit starts with an H.264 SPS or H.265 VPS/SPS.
pub(crate) fn opens_with_parameter_set(unit: &[u8], codec: Codec) -> bool {
	let header = match unit {
		[0, 0, 0, 1, header, ..] | [0, 0, 1, header, ..] => *header,
		_ => return false,
	};
	match codec {
		Codec::H265 => matches!((header >> 1) & 0x3f, 32 | 33),
		Codec::H264 => header & 0x1f == 7,
	}
}

#[cfg(test)]
mod test;
