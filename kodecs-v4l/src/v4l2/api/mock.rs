use std::cell::RefCell;
use std::io;
use std::os::raw::c_void;
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::Arc;

use super::vidioc;
use crate::device::{Device, Handle};

#[cfg(test)]
pub(crate) mod camera;
#[cfg(test)]
pub(crate) mod codec;

/// A fake kernel for this thread's V4L2 calls.
pub(crate) trait Driver {
	fn ioctl(&self, request: vidioc::_IOC_TYPE, argp: *mut c_void) -> io::Result<()>;

	/// Maps the buffer plane at `offset`, for which [`anonymous`] memory stands in.
	fn mmap(&self, len: usize, offset: libc::off_t) -> io::Result<*mut c_void>;

	/// Hears of each plane before it is unmapped.
	fn munmap(&self, start: *mut c_void);

	/// What `poll` reports, zero if the wait times out.
	fn poll(&self, events: i16) -> i16;
}

thread_local! {
	/// The driver answering this thread's calls, if any.
	static DRIVER: RefCell<Option<Rc<dyn Driver>>> = const { RefCell::new(None) };
}

/// Has `driver` answer this thread's calls until the guard drops.
pub(crate) fn install(driver: Rc<dyn Driver>) -> Installed {
	let prior = DRIVER.replace(Some(driver));
	assert!(prior.is_none(), "one driver per thread");
	Installed
}

pub(crate) struct Installed;

impl Drop for Installed {
	fn drop(&mut self) {
		DRIVER.set(None);
	}
}

/// Opens the installed driver's node, which is any file descriptor at all.
pub(crate) fn node() -> Device {
	let (fd, _) = UnixStream::pair().expect("open a socket");
	Device {
		handle: Arc::new(Handle::new(fd.into())),
	}
}

/// Maps `len` bytes of private anonymous memory, the only kind Miri maps.
///
/// A driver writes it through its own pointer, so Miri fails a test that lets a
/// slice of a buffer outlive the driver getting it back.
pub(crate) fn anonymous(len: usize) -> io::Result<*mut c_void> {
	// SAFETY: a null start without `MAP_FIXED` replaces no memory.
	let ptr = unsafe {
		libc::mmap(
			std::ptr::null_mut(),
			len,
			libc::PROT_READ | libc::PROT_WRITE,
			libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
			-1,
			0,
		)
	};
	if ptr == libc::MAP_FAILED {
		Err(io::Error::last_os_error())
	} else {
		Ok(ptr)
	}
}

/// Each answers from this thread's driver, or `None` without one.
pub(super) fn call(request: vidioc::_IOC_TYPE, argp: *mut c_void) -> Option<io::Result<()>> {
	Some(DRIVER.with_borrow(Clone::clone)?.ioctl(request, argp))
}

pub(super) fn mmap(len: usize, offset: libc::off_t) -> Option<io::Result<*mut c_void>> {
	Some(DRIVER.with_borrow(Clone::clone)?.mmap(len, offset))
}

pub(super) fn munmap(start: *mut c_void) {
	if let Some(driver) = DRIVER.with_borrow(Clone::clone) {
		driver.munmap(start);
	}
}

pub(crate) fn poll(events: i16) -> Option<i16> {
	Some(DRIVER.with_borrow(Clone::clone)?.poll(events))
}
