use std::io;

use crate::v4l2::vidioc;

/// Calls `ioctl(2)` with a V4L2 `request`, a [`vidioc`] code, and `argp`
/// pointing at its argument. Errors carry errno.
///
/// # Safety
///
/// - `fd` must be an open file descriptor; one that isn't a V4L2 node
///   typically fails with `ENOTTY`.
/// - `argp` must point at one initialized value of the type `request` names
///   (its `_IOR`/`_IOW`/`_IOWR` parameter in [`vidioc`]), valid for reads and
///   for writes the kernel makes back into it, as must any pointers inside
///   it, such as a multi-planar `v4l2_buffer`'s plane array.
/// - The call must not let the kernel write memory that Rust code still
///   borrows, such as by queueing a buffer whose frame a
///   [`Stream`](crate::io::mmap::Stream) has lent out.
/// - Memory the driver keeps using after the call returns, such as a
///   `V4L2_MEMORY_USERPTR` buffer it queues, must stay allocated and free of
///   conflicting Rust access until the driver releases it, by a dequeue or
///   `VIDIOC_STREAMOFF`.
pub unsafe fn ioctl(
	fd: std::os::raw::c_int,
	request: vidioc::_IOC_TYPE,
	argp: *mut std::os::raw::c_void,
) -> io::Result<()> {
	#[cfg(any(test, feature = "fuzz"))]
	if let Some(result) = mock::call(request, argp) {
		return result;
	}

	// SAFETY: the caller upholds this function's contract.
	// `request` is libc's `Ioctl` type, which the C prototype
	// widens correctly; variadic `syscall` would pass a 32-bit `fd` (and, on
	// musl, a sign-bit `request`) with undefined upper register bits.
	let ret = unsafe { libc::ioctl(fd, request, argp) };

	if ret == -1 {
		Err(io::Error::last_os_error())
	} else {
		Ok(())
	}
}

/// Maps the `length` bytes of a buffer at `offset`, the cookie `VIDIOC_QUERYBUF`
/// reports, into this process for reading and writing (`mmap(2)`). Errors carry
/// errno.
///
/// The caller owns the mapping until it calls [`munmap`]. While the buffer is
/// queued with the driver, the device may write it at any time, so Rust code may
/// hold no reference to it then.
pub fn mmap(fd: std::os::raw::c_int, length: usize, offset: libc::off_t) -> io::Result<*mut std::os::raw::c_void> {
	#[cfg(any(test, feature = "fuzz"))]
	if let Some(result) = mock::mmap(length, offset) {
		return result;
	}

	// SAFETY: a null start without `MAP_FIXED` asks for a fresh address, so this
	// replaces no memory, and a bad `fd` only fails.
	let ret = unsafe {
		libc::mmap(
			std::ptr::null_mut(),
			length,
			libc::PROT_READ | libc::PROT_WRITE,
			libc::MAP_SHARED,
			fd,
			offset,
		)
	};
	if ret == libc::MAP_FAILED {
		Err(io::Error::last_os_error())
	} else {
		Ok(ret)
	}
}

/// Calls `munmap(2)`. Errors carry errno.
///
/// # Safety
///
/// `start` and `length` must cover only mappings the caller owns, such as one
/// from [`mmap`], and nothing may access that range afterward.
pub unsafe fn munmap(start: *mut std::os::raw::c_void, length: usize) -> io::Result<()> {
	#[cfg(any(test, feature = "fuzz"))]
	mock::munmap(start);

	// SAFETY: the caller upholds this function's contract.
	let ret = unsafe { libc::munmap(start, length) };
	if ret == -1 {
		Err(io::Error::last_os_error())
	} else {
		Ok(())
	}
}

#[cfg(any(test, feature = "fuzz"))]
pub(crate) mod mock;
