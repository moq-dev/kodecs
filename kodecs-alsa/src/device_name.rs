//! Enumerate devices in the ALSA configuration.
use core::ptr;
use libc::{c_int, c_void};

use super::error::*;
use super::{Card, Direction};
use core::ffi::CStr;
use std::string::String;

/// [snd_device_name_hint](http://www.alsa-project.org/alsa-doc/alsa-lib/group___control.html) wrapper
///
/// Iterate over the devices the ALSA configuration defines, including plugins like `default`.
#[derive(Debug)]
pub struct HintIter(*mut *mut c_void, isize);

impl Drop for HintIter {
	fn drop(&mut self) {
		unsafe {
			crate::loaded().snd_device_name_free_hint(self.0);
		}
	}
}

impl HintIter {
	/// List the hints for one interface on `card`, or on every card and the global configuration
	/// when `card` is `None`.
	///
	/// Typical interfaces are `c"pcm"`, `c"ctl"`, `c"rawmidi"`, `c"timer"`, `c"seq"` and `c"hwdep"`.
	pub fn new(card: Option<&Card>, iface: &CStr) -> Result<HintIter> {
		let mut p = ptr::null_mut();
		let cnr = card.map(|c| c.get_index()).unwrap_or(-1) as c_int;
		acheck!(snd_device_name_hint(cnr, iface.as_ptr(), &mut p)).map(|_| HintIter(p, 0))
	}
}

impl Iterator for HintIter {
	type Item = Hint;
	fn next(&mut self) -> Option<Hint> {
		if self.0.is_null() {
			return None;
		}
		let p = unsafe { *self.0.offset(self.1) };
		if p.is_null() {
			return None;
		}
		self.1 += 1;
		Some(Hint::new(p))
	}
}

/// [snd_device_name_get_hint](http://www.alsa-project.org/alsa-doc/alsa-lib/group___control.html) wrapper
#[derive(Debug, Clone)]
pub struct Hint {
	/// The device name to open, such as `hw:CARD=PCH,DEV=0` or `default`.
	pub name: Option<String>,
	/// A human-readable description, possibly spanning several lines.
	pub desc: Option<String>,
	/// The only direction the device supports, or `None` when it supports both.
	pub direction: Option<Direction>,
}

impl Hint {
	fn get<T>(p: *const c_void, name: &CStr, read: impl FnOnce(&str) -> T) -> Option<T> {
		let c = unsafe { crate::loaded().snd_device_name_get_hint(p, name.as_ptr()) };
		// SAFETY: ALSA returns null or a string it allocated for the caller.
		unsafe { from_alloc("snd_device_name_get_hint", c, read) }.ok()
	}

	fn new(p: *const c_void) -> Hint {
		let direction = Self::get(p, c"IOID", |id| crate::api::ioid(id.as_bytes()))
			.flatten()
			.map(|capture| {
				if capture {
					Direction::Capture
				} else {
					Direction::Playback
				}
			});
		Hint {
			name: Self::get(p, c"NAME", str::to_owned),
			desc: Self::get(p, c"DESC", str::to_owned),
			direction,
		}
	}
}
