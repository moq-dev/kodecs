use std::time::Duration;

use crate::{
	Instant,
	packet::{TimeSpan, TimeStamp},
	protocol::time::TimeBase,
};

/// The peer's clock on ours, corrected only by the drift that jitter cannot explain.
///
/// The estimate never leaves the range the jitter itself spans by more than the drift of three
/// [`DriftWindow`]s, however large or correlated that jitter is.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(super) struct SynchronizedRemoteClock {
	time_base: TimeBase,
	last_monotonic_instant: Option<Instant>,
	window: DriftWindow,
}

/// How far a [`DriftWindow`] moved the clock.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct ClockAdjustment(TimeSpan);

/// The drift averaged over a window of samples, judged by the window before it.
///
/// libsrt follows every average, but a burst of queueing or a step in delay moves one too. How
/// far to trust it cannot come from the spread of its samples, which are not independent, so the
/// clock moves only as far as two averages in a row agree on.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct DriftWindow {
	samples: u16,
	/// The sum of the samples in microseconds.
	sum: i64,
	/// The last window's average, less the correction made since.
	previous: TimeSpan,
}

impl DriftWindow {
	/// As in libsrt.
	const SAMPLES: u16 = 1_000;

	fn after(previous: TimeSpan) -> Self {
		Self {
			samples: 0,
			sum: 0,
			previous,
		}
	}

	/// The drift both this window and the last measured, zero when they disagree on its sign,
	/// once the window ends.
	fn add(&mut self, drift: TimeSpan) -> Option<TimeSpan> {
		self.samples += 1;
		self.sum += i64::from(drift.as_micros());
		if self.samples < Self::SAMPLES {
			return None;
		}

		let mean = self.sum / i64::from(self.samples);
		let mean = TimeSpan::from_micros(i32::try_from(mean).expect("an average of i32s is an i32"));
		let agreed = TimeSpan::ZERO.clamp(mean.min(self.previous), mean.max(self.previous));
		*self = Self::after(mean - agreed);
		Some(agreed)
	}
}

impl SynchronizedRemoteClock {
	/// The clock the handshake read, which only drift moves from then on.
	pub(super) fn new(time_base: TimeBase) -> Self {
		Self {
			time_base,
			last_monotonic_instant: None,
			window: DriftWindow::after(TimeSpan::ZERO),
		}
	}

	/// Sample the drift from a packet the peer stamped `ts` as it left, arriving at `now`.
	pub(super) fn sample(&mut self, now: Instant, ts: TimeStamp) -> Option<ClockAdjustment> {
		let drift = self.window.add(self.time_base.timestamp_from(now) - ts)?;
		self.time_base.adjust(now, drift);
		(drift != TimeSpan::ZERO).then_some(ClockAdjustment(drift))
	}

	/// Keep the epoch of the 32-bit timestamps current, which are read by their distance from it.
	/// A peer can go longer than that without a packet that samples the drift.
	pub(super) fn advance(&mut self, now: Instant) {
		self.time_base.adjust(now, TimeSpan::ZERO);
	}

	pub(super) fn monotonic_instant_from(&mut self, ts: TimeStamp) -> Instant {
		let instant = self.instant_from(ts);
		match self.last_monotonic_instant {
			Some(last) if last >= instant => last,
			_ => {
				self.last_monotonic_instant = Some(instant);
				instant
			}
		}
	}

	pub(super) fn deadline(&self, ts: TimeStamp, delay: Duration) -> Instant {
		self.time_base.deadline(ts, delay)
	}

	pub(super) fn instant_from(&self, ts: TimeStamp) -> Instant {
		self.time_base.instant_from(ts)
	}
}

#[cfg(test)]
mod test;
