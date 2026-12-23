use std::fmt;
use std::num::TryFromIntError;
use std::time::Duration;

use libc::time_t;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
/// A `timeval`-style timestamp; [`buffer::Flags`](crate::buffer::Flags) names its clock.
pub struct Timestamp {
	/// Whole seconds
	pub sec: time_t,
	/// Microseconds past `sec`, below one million
	pub usec: time_t,
}

impl fmt::Display for Timestamp {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let floating: f64 = self.sec as f64 + self.usec as f64 / 1_000_000.0;
		write!(f, "{} [s]", floating)
	}
}

/// Drops what is left past whole microseconds, and fails past the range of `time_t`.
impl TryFrom<Duration> for Timestamp {
	type Error = TryFromIntError;

	fn try_from(duration: Duration) -> Result<Self, Self::Error> {
		Ok(Self {
			sec: duration.as_secs().try_into()?,
			// Below one million, which any `time_t` holds.
			usec: duration.subsec_micros() as time_t,
		})
	}
}

/// Fails on a negative field, which no length of time has.
impl TryFrom<Timestamp> for Duration {
	type Error = TryFromIntError;

	fn try_from(timestamp: Timestamp) -> Result<Self, Self::Error> {
		Ok(Self::from_secs(timestamp.sec.try_into()?).saturating_add(Self::from_micros(timestamp.usec.try_into()?)))
	}
}

#[cfg(test)]
mod test;
