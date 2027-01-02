//! Adapt device waits, shared NAL parsers and owned Bytes to the Rattle state.

use std::time::Duration;

use bytes::Bytes;

use crate::api::{self, Buffer, FramingError, Keyframe, ParameterSets};
pub(crate) use crate::api::{Drained, TimestampQueue, Unit};
use crate::{Codec, EncodedFrame, Error};

pub(crate) const STUCK: Duration = Duration::from_secs(10);

/// A codec can return an input without producing output. Give the native
/// output wait 3% of a 60 Hz frame before checking input again.
const INPUT_RECHECK: Duration = Duration::from_micros(500);

/// Drain before each nonblocking input attempt. Only a missed attempt can
/// wait for output, and only for the first event in the next drain.
pub(crate) fn wait_for_input<T>(
	mut attempt: impl FnMut(Duration) -> Result<(Drained, Option<T>), Error>,
) -> Result<T, Error> {
	let mut stall = Stall::new(STUCK);
	let mut timeout = Duration::ZERO;
	loop {
		let (found, slot) = attempt(timeout)?;
		if let Some(slot) = slot {
			return Ok(slot);
		}
		stall.waited(timeout, found);
		if stall.stuck() {
			return Err(Error::Stuck(STUCK));
		}
		timeout = INPUT_RECHECK;
	}
}

pub(crate) struct Stall {
	limit: u128,
	silent: u128,
}

impl Stall {
	pub(crate) const fn new(limit: Duration) -> Self {
		Self {
			limit: limit.as_nanos(),
			silent: 0,
		}
	}

	pub(crate) fn waited(&mut self, wait: Duration, found: Drained) {
		self.silent = api::silence(self.silent, wait.as_nanos(), found);
	}

	pub(crate) fn stuck(&self) -> bool {
		self.silent >= self.limit
	}
}

#[cfg(any(test, feature = "fuzz"))]
impl Default for TimestampQueue {
	fn default() -> Self {
		Self::new()
	}
}

#[cfg(any(test, feature = "fuzz"))]
impl TimestampQueue {
	// Independent bounds for the reorder and dropped-frame tests.
	pub(crate) const LIMIT: usize = 256;
	#[cfg(test)]
	const REORDER: usize = 16;
}

fn framing(error: FramingError) -> Error {
	Error::Codec(
		match error {
			FramingError::StartCode => "MediaCodec keyframe lacks a leading Annex B start code",
			FramingError::Bounds => "MediaCodec produced invalid NAL boundaries",
			FramingError::Missing => "MediaCodec produced a keyframe without its parameter sets",
			FramingError::Memory => return Error::OutOfMemory,
		}
		.into(),
	)
}

/// Feed each NAL and the cursor just past it. The shared parsers own header
/// validation, including which malformed units to skip.
fn parse<'a>(
	codec: Codec,
	stream: &'a [u8],
	mut each: impl FnMut(Unit, &'a [u8], usize) -> Result<(), FramingError>,
) -> Result<(), Error> {
	let malformed =
		|error: &dyn std::fmt::Display| Error::Codec(format!("MediaCodec produced a bad Annex B stream: {error}"));
	match codec {
		Codec::H264 => {
			let mut rest = stream;
			while let Some(nal) = kodecs_h264::Nalu::next(&mut rest, stream.len()).map_err(|error| malformed(&error))? {
				each(
					api::classify(false, nal.header.type_.value()),
					nal.raw,
					stream.len() - rest.len(),
				)
				.map_err(framing)?;
			}
		}
		Codec::H265 => {
			let mut units = kodecs_h265::Units::new(stream);
			while let Some(nal) = units.next(stream.len()).map_err(|error| malformed(&error))? {
				each(api::classify(true, nal.kind()), nal.data(), stream.len() - units.left()).map_err(framing)?;
			}
		}
	}
	Ok(())
}

#[cfg(any(test, feature = "fuzz"))]
pub(crate) fn visit<'a>(
	codec: Codec,
	stream: &'a [u8],
	mut each: impl FnMut(Unit, &'a [u8], usize),
) -> Result<(), Error> {
	parse(codec, stream, |kind, nal, end| {
		each(kind, nal, end);
		Ok(())
	})
}

#[cfg(any(test, feature = "fuzz"))]
pub(crate) fn has_parameter_sets(codec: Codec, unit: &[u8]) -> bool {
	let mut found = [codec == Codec::H264, false, false];
	visit(codec, unit, |unit, _, _| {
		if let Unit::Set(kind) = unit {
			found[kind] = true;
		}
	})
	.is_ok_and(|()| !found.contains(&false))
}

pub(crate) struct EncoderState {
	codec: Codec,
	pub(crate) keyframe: Keyframe,
	timestamps: TimestampQueue,
	sets: ParameterSets,
}

impl EncoderState {
	pub(crate) fn new(codec: Codec) -> Self {
		Self {
			codec,
			keyframe: Keyframe::Idle,
			timestamps: TimestampQueue::new(),
			sets: ParameterSets::new(),
		}
	}

	pub(crate) fn push_timestamp(&mut self, sample_time: i64, timestamp: u64) {
		self.timestamps.push(sample_time, timestamp);
	}

	fn buffer(&mut self, unit: &[u8], config: bool) -> Result<Option<Vec<u8>>, Error> {
		let mut buffer = Buffer::new(self.codec == Codec::H265, config, unit).map_err(framing)?;
		parse(self.codec, unit, |kind, nal, end| {
			buffer.visit(&self.sets, unit, kind, nal, end)
		})?;
		self.sets.commit(buffer, unit).map_err(framing)
	}

	pub(crate) fn add_parameter_sets(&mut self, config: &[u8]) -> Result<(), Error> {
		self.buffer(config, true).map(drop)
	}

	pub(crate) fn output(&mut self, sample_time: i64, keyframe: bool, unit: Bytes) -> Result<EncodedFrame, Error> {
		// The NDK slot has already been released. Retire this output even
		// on a framing error so fallback pairing cannot reuse its timestamp.
		let timestamp = self.timestamps.take(sample_time);
		self.keyframe.observe(sample_time, keyframe);
		let payload = if keyframe {
			self.buffer(&unit, false)?.map_or(unit, Bytes::from)
		} else {
			self.sets.picture();
			unit
		};
		Ok(EncodedFrame {
			timestamp,
			payload,
			keyframe,
		})
	}
}

#[cfg(test)]
mod test;
