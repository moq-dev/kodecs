//! ALSA's unversioned timestamp getters follow the loaded library's time ABI.

use std::mem::MaybeUninit;

/// A PCM clock reading with seconds wide enough for Linux time64.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Timestamp {
	/// Whole seconds on the selected PCM clock.
	pub tv_sec: i64,
	/// Nanoseconds within the second.
	pub tv_nsec: u32,
}

// The first eight bytes hold either one i64 or a pair of 32-bit words.
// Only the low word of the second slot is guaranteed to be initialized.
#[repr(C, align(8))]
pub(crate) struct Buffer {
	first: i64,
	#[cfg(target_endian = "big")]
	high: MaybeUninit<u32>,
	nanos: u32,
	#[cfg(target_endian = "little")]
	high: MaybeUninit<u32>,
}

impl Timestamp {
	pub(super) fn read(get: impl FnOnce(*mut Buffer)) -> Self {
		// A time32 writer touches only the first eight bytes. A time64 writer
		// replaces the sentinel with POSIX nanoseconds (0..1_000_000_000).
		let mut out = Buffer {
			first: 0,
			nanos: u32::MAX,
			high: MaybeUninit::uninit(),
		};
		get(&mut out);
		let (tv_sec, tv_nsec) = crate::api::timestamp(out.first, out.nanos, cfg!(target_endian = "big"));
		Self { tv_sec, tv_nsec }
	}
}

#[cfg(test)]
mod test;
