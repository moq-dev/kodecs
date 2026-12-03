//! RTMP timestamps are 32-bit unsigned integers representing the number of milliseconds from
//! an unknown epoch.
//!
//! Arithmetic wraps modulo 2<sup>32</sup>. Use [`RtmpTimestamp::cmp_adjacent`] to compare
//! timestamps known to be within 2<sup>31</sup> - 1 milliseconds of each other.
//!
//! # Examples
//!
//! ```
//! use std::cmp::Ordering;
//! use kodecs_rtmp::time::RtmpTimestamp;
//!
//! let before = RtmpTimestamp::new(u32::MAX);
//! let after = before + 1;
//!
//! assert_eq!(after, 0);
//! assert_eq!(before.cmp_adjacent(after), Some(Ordering::Less));
//! assert_eq!(after.cmp_adjacent(RtmpTimestamp::new(0x8000_0000)), None);
//! ```

use std::cmp::Ordering;
use std::num::Wrapping;
use std::ops::{Add, Sub};
use std::time::Duration;

/// The representation of a RTMP timestamp
#[derive(Eq, PartialEq, Debug, Copy, Clone)]
pub struct RtmpTimestamp {
	/// The time (as milliseconds from an unknown epoch) being represented by the timestamp
	pub value: u32,
}

impl RtmpTimestamp {
	/// Creates a new timestamp with the specified time value
	pub fn new(initial_value: u32) -> Self {
		RtmpTimestamp { value: initial_value }
	}

	/// Compares adjacent RTMP timestamps across wraparound.
	///
	/// Returns `None` when the values are exactly half a cycle (2<sup>31</sup> milliseconds)
	/// apart. The comparison assumes a separation of at most 2<sup>31</sup> - 1 milliseconds.
	/// It can be cyclic across a wider span, so unwrap timestamps before sorting such a span.
	pub fn cmp_adjacent(&self, other: Self) -> Option<Ordering> {
		let delta = self.value.wrapping_sub(other.value) as i32;
		match delta {
			i32::MIN => None,
			_ => Some(delta.cmp(&0)),
		}
	}

	/// Converts elapsed time to whole milliseconds modulo 2^32.
	pub(crate) fn from_elapsed(elapsed: Duration) -> Self {
		Self::new(elapsed.as_millis() as u32)
	}

	/// Sets the timestamp to a new time value
	pub fn set(&mut self, new_value: u32) {
		self.value = new_value;
	}
}

impl Add for RtmpTimestamp {
	type Output = RtmpTimestamp;

	fn add(self, other: RtmpTimestamp) -> Self {
		RtmpTimestamp {
			value: add_values(self.value, other.value),
		}
	}
}

impl Add<u32> for RtmpTimestamp {
	type Output = RtmpTimestamp;

	fn add(self, other: u32) -> Self {
		RtmpTimestamp {
			value: add_values(self.value, other),
		}
	}
}

impl Sub for RtmpTimestamp {
	type Output = RtmpTimestamp;

	fn sub(self, other: RtmpTimestamp) -> Self {
		RtmpTimestamp {
			value: sub_values(self.value, other.value),
		}
	}
}

impl Sub<u32> for RtmpTimestamp {
	type Output = RtmpTimestamp;

	fn sub(self, other: u32) -> Self {
		RtmpTimestamp {
			value: sub_values(self.value, other),
		}
	}
}

impl PartialEq<u32> for RtmpTimestamp {
	fn eq(&self, other: &u32) -> bool {
		self.value == *other
	}
}

impl PartialEq<RtmpTimestamp> for u32 {
	fn eq(&self, other: &RtmpTimestamp) -> bool {
		self == &other.value
	}
}

fn add_values(value1: u32, value2: u32) -> u32 {
	(Wrapping(value1) + Wrapping(value2)).0
}

fn sub_values(value1: u32, value2: u32) -> u32 {
	(Wrapping(value1) - Wrapping(value2)).0
}

#[cfg(test)]
mod tests {
	use std::cmp::Ordering;

	use super::RtmpTimestamp;

	#[test]
	fn two_timestamps_can_be_added_together() {
		let time1 = RtmpTimestamp::new(50);
		let time2 = RtmpTimestamp::new(60);
		let result = time1 + time2;

		assert_eq!(result.value, 110);
	}

	#[test]
	fn can_add_number_to_timestamp() {
		let time = RtmpTimestamp::new(50);
		let result = time + 60;

		assert_eq!(result.value, 110);
	}

	#[test]
	fn can_add_timestamps_that_overflow_u32() {
		let time1 = RtmpTimestamp::new(u32::MAX);
		let time2 = RtmpTimestamp::new(60);
		let result = time1 + time2;

		assert_eq!(result.value, 59);
	}

	#[test]
	fn can_add_number_to_timestamp_that_overflows_u32() {
		let time = RtmpTimestamp::new(u32::MAX);
		let result = time + 60;

		assert_eq!(result.value, 59);
	}

	#[test]
	fn two_timestamps_can_be_subtracted_from_each_other() {
		let time1 = RtmpTimestamp::new(60);
		let time2 = RtmpTimestamp::new(50);
		let result = time1 - time2;

		assert_eq!(result.value, 10);
	}

	#[test]
	fn can_subtract_number_from_timestamp() {
		let time = RtmpTimestamp::new(60);
		let result = time - 50;

		assert_eq!(result.value, 10);
	}

	#[test]
	fn can_subtract_timestamps_that_underflow() {
		let time1 = RtmpTimestamp::new(0);
		let time2 = RtmpTimestamp::new(50);
		let result = time1 - time2;

		assert_eq!(result.value, u32::MAX - 49);
	}

	#[test]
	fn can_subtract_number_from_timestamp_that_underflow_u32() {
		let time = RtmpTimestamp::new(0);
		let result = time - 50;

		assert_eq!(result.value, u32::MAX - 49);
	}

	#[test]
	fn compares_adjacent_timestamps_in_both_directions() {
		for (left, right, expected) in [
			(50, 50, Some(Ordering::Equal)),
			(u32::MAX, 0, Some(Ordering::Less)),
			(0, 0x7fff_ffff, Some(Ordering::Less)),
			(0, 0x8000_0000, None),
			(0, 0x8000_0001, Some(Ordering::Greater)),
		] {
			let left = RtmpTimestamp::new(left);
			let right = RtmpTimestamp::new(right);
			assert_eq!(left.cmp_adjacent(right), expected, "{left:?} vs {right:?}");
			assert_eq!(
				right.cmp_adjacent(left),
				expected.map(Ordering::reverse),
				"{right:?} vs {left:?}"
			);
		}
	}
}
