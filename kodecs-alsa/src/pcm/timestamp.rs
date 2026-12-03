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

#[repr(C)]
#[derive(Clone, Copy)]
struct Time32 {
	seconds: i32,
	nanos: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Time64 {
	seconds: i64,
	// Linux time64 stores a long or a padded 32-bit long in this eight-byte slot.
	// The low word carries the nanoseconds on both ABIs.
	#[cfg(target_endian = "big")]
	high: MaybeUninit<u32>,
	nanos: u32,
	#[cfg(target_endian = "little")]
	high: MaybeUninit<u32>,
}

#[repr(C, align(8))]
pub(crate) union Buffer {
	narrow: Time32,
	wide: Time64,
}

impl Timestamp {
	pub(super) fn read(get: impl FnOnce(*mut Buffer)) -> Self {
		// A time32 writer touches only the first eight bytes. A time64 writer
		// replaces this sentinel with a POSIX nanosecond value (0..1_000_000_000).
		let mut out = Buffer {
			wide: Time64 {
				seconds: 0,
				nanos: u32::MAX,
				high: MaybeUninit::uninit(),
			},
		};
		get(&mut out);
		// The low nanosecond word is initialized in either case. Read only the
		// selected layout's fields, since the library can leave padding undefined.
		unsafe {
			if out.wide.nanos == u32::MAX {
				Self {
					tv_sec: out.narrow.seconds.into(),
					tv_nsec: out.narrow.nanos,
				}
			} else {
				Self {
					tv_sec: out.wide.seconds,
					tv_nsec: out.wide.nanos,
				}
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn time32_sign_extends_seconds() {
		let stamp = Timestamp::read(|out| unsafe {
			out.cast::<Time32>().write(Time32 {
				seconds: -2,
				nanos: 999_999_999,
			})
		});
		assert_eq!(
			stamp,
			Timestamp {
				tv_sec: -2,
				tv_nsec: 999_999_999
			}
		);
	}

	#[test]
	fn time64_preserves_seconds_past_2038_and_zero_nanos() {
		let seconds = i64::from(i32::MAX) + 1;
		let stamp = Timestamp::read(|out| unsafe {
			out.cast::<Time64>().write(Time64 {
				seconds,
				nanos: 0,
				high: MaybeUninit::uninit(),
			})
		});
		assert_eq!(
			stamp,
			Timestamp {
				tv_sec: seconds,
				tv_nsec: 0
			}
		);
	}
}
