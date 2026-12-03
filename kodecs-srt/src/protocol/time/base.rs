use std::time::Duration;

use crate::Instant;

use crate::packet::{TimeSpan, TimeStamp};

#[derive(Copy, Clone, Debug)]
pub(crate) struct TimeBase {
	// Corresponding points on the local and peer clocks.
	reference_time: Instant,
	reference_ts: TimeStamp,
}

impl TimeBase {
	pub(crate) fn new(start_time: Instant) -> Self {
		Self {
			reference_time: start_time,
			reference_ts: TimeStamp::MIN,
		}
	}

	pub(crate) fn timestamp_from(&self, instant: Instant) -> TimeStamp {
		if instant < self.reference_time {
			self.reference_ts - (self.reference_time - instant)
		} else {
			self.reference_ts + (instant - self.reference_time)
		}
	}

	pub(crate) fn instant_from(&self, timestamp: TimeStamp) -> Instant {
		self.deadline(timestamp, Duration::ZERO)
	}

	/// Maps a peer timestamp plus a local delay, even when the send time predates the origin.
	pub(crate) fn deadline(&self, timestamp: TimeStamp, delay: Duration) -> Instant {
		let offset = (timestamp - self.reference_ts).as_micros();
		let span = Duration::from_micros(u64::from(offset.unsigned_abs()));
		if offset >= 0 {
			self.reference_time.saturating_add(delay).saturating_add(span)
		} else if span > delay {
			self.reference_time.saturating_sub(span - delay)
		} else {
			self.reference_time.saturating_add(delay - span)
		}
	}

	/// Aligns the peer timestamp at `now` by its measured drift from local time.
	pub(crate) fn adjust(&mut self, now: Instant, drift: TimeSpan) {
		// Adjust on the wrapping peer clock: its epoch may predate the driver's origin.
		self.reference_ts = self.timestamp_from(now) - drift;
		self.reference_time = now;
	}
}

#[cfg(test)]
mod timebase {
	use proptest::prelude::*;

	use super::*;

	proptest! {
		#[test]
		fn timestamp_roundtrip(expected_ts: u32) {
			let timebase = TimeBase::new(Instant::from_elapsed(Duration::from_micros(expected_ts as u64)));
			let expected_ts = TimeStamp::from_micros(expected_ts);

			let ts = timebase.timestamp_from(timebase.instant_from(expected_ts));

			prop_assert_eq!(ts, expected_ts);
		}

		#[test]
		fn timestamp_from(expected_offset: i32, n in -2..2) {
			let expected_offset = TimeSpan::from_micros(expected_offset / 2);
			let now = Instant::from_elapsed(Duration::from_micros(u32::MAX as u64) * 3);
			let timebase = TimeBase::new(now);
			// adjust the test instant time enough so that
			// 1) underflow and overflow are avoided
			// 2) TimeStamp rollover is covered
			let adjustment = ((u32::MAX as u64 + 1) as i64) * (n as i64);
			let instant = if adjustment > 0 {
				now.saturating_add(Duration::from_micros(adjustment as u64)) + expected_offset
			} else {
				now.saturating_sub(Duration::from_micros(-adjustment as u64)) + expected_offset
			};

			let ts = timebase.timestamp_from(instant);

			prop_assert_eq!(ts, TimeStamp::MIN + expected_offset);
		}

		#[test]
		fn adjust(drift: i16, clock_delta: i16) {
			// Both signed i16 offsets must fit before and after the start.
			let start = Instant::from_elapsed(Duration::from_micros(1 << 16));
			let drift = TimeSpan::from_micros(drift as i32);
			let clock_delta = TimeSpan::from_micros(clock_delta as i32);
			let mut timebase = TimeBase::new(start);
			let original_ts = timebase.timestamp_from(start);
			let now = start + clock_delta;

			timebase.adjust(now, drift);

			let original_time = timebase.instant_from(original_ts);
			assert_eq!(start + drift, original_time);

			let ts = timebase.timestamp_from(start);
			prop_assert_eq!(ts, original_ts - drift);
		}
	}

	#[test]
	fn timestamp_from_past() {
		let now = Instant::from_elapsed(Duration::from_micros(u32::MAX as u64));
		let timebase = TimeBase::new(now);

		let ts = timebase.timestamp_from(now + TimeSpan::MIN);

		assert_eq!(ts, TimeStamp::MIN + TimeSpan::MIN);
	}

	#[test]
	fn timestamp_from_future() {
		let now = Instant::ZERO;
		let timebase = TimeBase::new(now);

		let ts = timebase.timestamp_from(now + TimeSpan::MAX);

		assert_eq!(ts, TimeStamp::MIN + TimeSpan::MAX);
	}
}
