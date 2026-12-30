//! Arithmetic on the wire's wrapping numbers.

use std::{
	cmp::Ordering,
	fmt,
	ops::{Add, AddAssign, Sub},
};

use crate::api;
pub(crate) use crate::api::{FullAckSeqNumber, MsgNumber, SeqNumber, SocketId};

impl SeqNumber {
	pub(crate) const MAX: u32 = 1 << 31;
	#[cfg(test)]
	pub(crate) const MAX_DIFF: u32 = Self::MAX / 2;

	pub(crate) fn new_truncate(from: u32) -> Self {
		Self(api::truncate(from, false))
	}

	pub(crate) fn as_raw(&self) -> u32 {
		self.0
	}
}

impl Add<u32> for SeqNumber {
	type Output = Self;

	fn add(self, offset: u32) -> Self {
		Self(api::add(self.0, offset, false))
	}
}

impl AddAssign<u32> for SeqNumber {
	fn add_assign(&mut self, offset: u32) {
		*self = *self + offset
	}
}

impl Sub<u32> for SeqNumber {
	type Output = Self;

	fn sub(self, offset: u32) -> Self {
		Self(api::subtract(self.0, offset, false))
	}
}

/// How far the first is past the second.
impl Sub for SeqNumber {
	type Output = u32;

	fn sub(self, other: Self) -> u32 {
		api::subtract(self.0, other.0, false)
	}
}

/// Numbers more than half the space apart wrapped.
impl Ord for SeqNumber {
	fn cmp(&self, other: &Self) -> Ordering {
		api::compare(self.0, other.0, false).cmp(&0)
	}
}

impl PartialOrd for SeqNumber {
	fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
		Some(self.cmp(other))
	}
}

impl fmt::Display for SeqNumber {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		write!(f, "{}", self.0)
	}
}

#[cfg(test)]
mod test;
