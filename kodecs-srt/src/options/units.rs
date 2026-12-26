use std::{
	fmt,
	ops::{Add, Deref, Div, Mul, Sub},
	time::Duration,
};

macro_rules! unit {
	($name:ident, $suffix:literal $(, $op:ident => $trait:ident)*) => {
		#[derive(Debug, Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash)]
		pub(crate) struct $name(pub(crate) u64);

		impl Deref for $name {
			type Target = u64;
			fn deref(&self) -> &Self::Target { &self.0 }
		}
		impl From<$name> for u64 { fn from(value: $name) -> Self { value.0 } }
		impl fmt::Display for $name {
			fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "{} {}", self.0, $suffix) }
		}
		$(impl $trait for $name {
			type Output = Self;
			fn $op(self, rhs: Self) -> Self { Self(self.0.$op(rhs.0)) }
		})*
	};
}

unit!(ByteCount, "bytes", mul => Mul);

impl From<ByteCount> for usize {
	fn from(value: ByteCount) -> Self {
		value.0 as usize
	}
}

unit!(PacketSize, "bytes", add => Add, sub => Sub);

impl From<PacketSize> for usize {
	fn from(value: PacketSize) -> Self {
		value.0 as usize
	}
}

unit!(PacketCount, "packets");

impl From<PacketCount> for usize {
	fn from(value: PacketCount) -> Self {
		value.0 as usize
	}
}

unit!(DataRate, "bytes/s");

unit!(PacketRate, "packets/s");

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
