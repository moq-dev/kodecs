//! The wire's wrapping microsecond clock.

use std::{cmp::Ordering, ops::Add, time::Duration};

pub(crate) use crate::api::TimeStamp;

#[cfg(test)]
mod span;
#[cfg(test)]
pub(crate) use span::TimeSpan;

impl TimeStamp {
	#[cfg(test)]
	pub(crate) const MAX: TimeStamp = TimeStamp(u32::MAX);
	#[cfg(test)]
	pub(crate) const MIN: TimeStamp = TimeStamp(0);

	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) const fn from_micros(us: u32) -> Self {
		Self(us)
	}

	pub(crate) const fn as_micros(self) -> u32 {
		self.0
	}
}

/// The shorter way round, so times half a clock apart don't compare.
impl Ord for TimeStamp {
	fn cmp(&self, other: &Self) -> Ordering {
		crate::api::timestamp_diff(self.0, other.0).cmp(&0)
	}
}

impl PartialOrd for TimeStamp {
	fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
		Some(self.cmp(other))
	}
}

impl Add<Duration> for TimeStamp {
	type Output = TimeStamp;

	fn add(self, rhs: Duration) -> Self::Output {
		// The clock wraps every 2^32 microseconds, so only the low bits move it.
		Self(crate::api::clock_add(self.0, rhs.as_micros() as u32))
	}
}

#[cfg(test)]
mod test;
