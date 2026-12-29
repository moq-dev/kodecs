use std::ptr::{self, NonNull};

use objc2_core_foundation::{CFBoolean, CFDictionary, CFRetained, CFString, CFType};
use objc2_video_toolbox::{VTSession, VTSessionCopyProperty};

use crate::Error;

mod decode;
mod encode;
mod pixel;
pub use decode::{DecodedFrame, Decoder};
pub use encode::Encoder;
pub use pixel::PixelBuffer;

fn check(op: &'static str, status: i32) -> Result<(), Error> {
	if status == 0 {
		Ok(())
	} else {
		Err(Error::Platform(op, status))
	}
}

/// # Safety
/// On success, ptr must be the +1 result of a CF Create or Copy function, or null.
unsafe fn created<T: objc2_core_foundation::Type>(
	op: &'static str,
	status: i32,
	ptr: *mut T,
) -> Result<CFRetained<T>, Error> {
	check(op, status)?;
	let ptr = NonNull::new(ptr).ok_or(Error::Output(op))?;
	// SAFETY: the caller hands us its Create/Copy retain.
	Ok(unsafe { CFRetained::from_raw(ptr) })
}

fn property(session: &VTSession, key: &CFString) -> Result<CFRetained<CFType>, Error> {
	let mut value: *mut CFType = ptr::null_mut();
	// SAFETY: value receives one owned CF object on a successful Copy.
	unsafe {
		let status = VTSessionCopyProperty(session, key, None, ptr::from_mut(&mut value).cast());
		created("VTSessionCopyProperty", status, value)
	}
}

fn require_hardware(session: &VTSession, key: &CFString) -> Result<(), Error> {
	let value = match property(session, key) {
		// The session was created with the hardware-required specification. Older
		// Apple releases may not expose the read-back property, which is unknown
		// rather than evidence that the required session fell back to software.
		Err(Error::Platform("VTSessionCopyProperty", status))
			if status == objc2_video_toolbox::kVTPropertyNotSupportedErr =>
		{
			return Ok(());
		}
		Err(error) => return Err(error),
		Ok(value) => value,
	};
	if value.downcast_ref::<CFBoolean>().is_some_and(CFBoolean::as_bool) {
		Ok(())
	} else {
		Err(Error::Hardware)
	}
}

fn flag(key: &CFString) -> CFRetained<CFDictionary<CFString, CFBoolean>> {
	CFDictionary::from_slices(&[key], &[CFBoolean::new(true)])
}
