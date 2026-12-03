use std::{ops::Sub, time::Duration};

/// A point in time measured from the driver's fixed monotonic origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Instant(Duration);

impl Instant {
	/// The driver's origin.
	pub const ZERO: Self = Self(Duration::ZERO);

	/// Constructs an instant from the time elapsed since the origin.
	pub const fn from_elapsed(elapsed: Duration) -> Self {
		Self(elapsed)
	}

	/// Returns the elapsed time to use when scheduling this instant on the driver's clock.
	pub const fn as_elapsed(self) -> Duration {
		self.0
	}

	/// Moves forward by a duration, saturating at the last representable instant.
	pub const fn saturating_add(self, duration: Duration) -> Self {
		Self(self.0.saturating_add(duration))
	}

	/// Moves back by a duration, saturating at the origin.
	pub const fn saturating_sub(self, duration: Duration) -> Self {
		Self(self.0.saturating_sub(duration))
	}

	/// Returns the time since an earlier instant, or zero if it is later.
	pub const fn saturating_duration_since(self, earlier: Self) -> Duration {
		self.0.saturating_sub(earlier.0)
	}
}

impl Sub for Instant {
	type Output = Duration;

	fn sub(self, earlier: Self) -> Duration {
		self.saturating_duration_since(earlier)
	}
}
