use std::{ops::Div, time::Duration};

use derive_more::{Add, Deref, Display, Into, Mul, Sub};

/// Amount of data in bytes.
#[derive(Debug, Deref, Display, Into, Mul, Copy, Clone, Eq, PartialEq, Ord, PartialOrd)]
#[display("{_0} bytes")]
pub(crate) struct ByteCount(pub(crate) u64);

impl From<ByteCount> for usize {
	fn from(value: ByteCount) -> Self {
		value.0 as usize
	}
}

/// Size of one packet in bytes.
#[derive(Debug, Deref, Display, Into, Add, Sub, Copy, Clone, Eq, PartialEq, Ord, PartialOrd)]
#[display("{_0} bytes")]
pub(crate) struct PacketSize(pub(crate) u64);

impl From<PacketSize> for usize {
	fn from(value: PacketSize) -> Self {
		value.0 as usize
	}
}

/// Number of packets.
#[derive(Debug, Deref, Display, Into, Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash)]
#[display("{_0} packets")]
pub(crate) struct PacketCount(pub(crate) u64);

impl From<PacketCount> for usize {
	fn from(value: PacketCount) -> Self {
		value.0 as usize
	}
}

/// Throughput in bytes per second.
#[derive(Debug, Deref, Display, Into, Copy, Clone, Eq, PartialEq, Ord, PartialOrd)]
#[display("{_0} bytes/s")]
pub(crate) struct DataRate(pub(crate) u64);

/// Throughput in packets per second.
#[derive(Debug, Deref, Display, Into, Copy, Clone, Eq, PartialEq, Ord, PartialOrd)]
#[display("{_0} packets/s")]
pub(crate) struct PacketRate(pub(crate) u64);

impl Div<PacketRate> for DataRate {
	type Output = PacketSize;

	/// The mean packet size, zero at no packet rate.
	fn div(self, rhs: PacketRate) -> Self::Output {
		PacketSize(self.0.checked_div(rhs.0).unwrap_or(0))
	}
}

impl DataRate {
	/// The time between packets of `size` at this rate in whole microseconds, or `None` for zero
	/// throughput or less than one microsecond.
	pub(crate) fn period(self, size: PacketSize) -> Option<Duration> {
		// Scale the size up to a rate in microseconds.
		let period = size.0.saturating_mul(1_000_000).checked_div(self.0)?;
		(period > 0).then(|| Duration::from_micros(period))
	}
}

#[cfg(test)]
mod test;
