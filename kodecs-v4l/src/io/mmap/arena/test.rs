use super::*;

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

/// A shared mapping of `len` bytes of a sealable memfd, standing in for a
/// device buffer, together with its file descriptor.
///
/// Tests run as threads of one process, so another thread can reuse a freed
/// address at once; `F_ADD_SEALS(F_SEAL_WRITE)` on the memfd detects whether
/// this mapping is still active without reading `/proc/self/maps`.
fn memfd(len: usize) -> (Mapping, OwnedFd) {
	let fd = unsafe {
		libc::memfd_create(
			c"kodecs-v4l-arena".as_ptr(),
			libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
		)
	};
	assert!(fd >= 0, "memfd_create: {}", io::Error::last_os_error());
	let fd = unsafe { OwnedFd::from_raw_fd(fd) };
	assert_eq!(unsafe { libc::ftruncate(fd.as_raw_fd(), len as libc::off_t) }, 0);
	let ptr = unsafe {
		libc::mmap(
			std::ptr::null_mut(),
			len,
			libc::PROT_READ | libc::PROT_WRITE,
			libc::MAP_SHARED,
			fd.as_raw_fd(),
			0,
		)
	};
	assert_ne!(ptr, libc::MAP_FAILED);
	(unsafe { Mapping::new(NonNull::new(ptr.cast()).unwrap(), len) }, fd)
}

/// Whether a writable shared mapping of `fd` still exists.
///
/// The kernel refuses `F_SEAL_WRITE` with `EBUSY` while any writable shared
/// mapping holds the memfd, leaving it unsealed, and seals it once every
/// mapping is gone.
fn mapped(fd: &OwnedFd) -> bool {
	let rc = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_ADD_SEALS, libc::F_SEAL_WRITE) };
	if rc == 0 {
		return false;
	}
	let err = io::Error::last_os_error();
	assert_eq!(err.raw_os_error(), Some(libc::EBUSY), "F_ADD_SEALS: {err}");
	true
}

#[test]
#[cfg_attr(miri, ignore = "opens /dev/null and seals a memfd")]
fn arena_drop_unmaps_every_buffer() {
	let dev_null = Arc::new(Handle::new(
		std::fs::File::open("/dev/null").expect("open /dev/null").into(),
	));
	// /dev/null is no V4L2 device, so it cannot grant buffers, and the claim goes
	// back.
	let claim = || dev_null.claim(buffer::Type::CaptureMplane);
	let count = NonZeroU32::new(4).unwrap();
	assert!(Arena::new(&dev_null, buffer::Type::CaptureMplane, count).is_err());

	let (small, small_fd) = memfd(4096);
	let (large, large_fd) = memfd(8192);
	let (split, split_fd) = memfd(4096);
	let arena = Arena {
		claim: claim().expect("claim the queue"),
		bufs: [vec![small, split], vec![large]]
			.map(|planes| Buffer { planes, queued: false })
			.into(),
		buf_type: buffer::Type::CaptureMplane,
		requested: true,
		streaming: false,
	};
	assert_eq!((arena.planes(0), arena.planes(1), arena.planes(2)), (2, 1, 0));
	assert_eq!(arena.plane(1, 0).unwrap().len(), 8192);
	assert_eq!(arena.plane(0, 1).unwrap().len(), 4096);
	assert!(arena.plane(1, 1).is_none());
	// A driver can report any index; one past the end must not panic.
	assert!(arena.plane(2, 0).is_none());
	assert!(arena.plane(u32::MAX, 0).is_none());
	assert!(claim().is_err());
	assert!([&small_fd, &large_fd, &split_fd].into_iter().all(mapped));

	drop(arena);
	assert!(![&small_fd, &large_fd, &split_fd].into_iter().any(mapped));
	claim().map(drop).expect("the queue is free again");
}

#[test]
fn mapping_lengths_fit_a_slice() {
	assert_eq!(mapping_len(0x7fff_ffff).unwrap(), 0x7fff_ffff);
	for length in [0x8000_0000, u32::MAX] {
		let len = mapping_len(length);
		if size_of::<usize>() == 4 {
			assert_eq!(len.unwrap_err().kind(), io::ErrorKind::InvalidData);
		} else {
			assert_eq!(len.unwrap() as u64, u64::from(length));
		}
	}
}

#[test]
fn mmap_offsets_never_wrap_negative() {
	assert_eq!(mmap_offset(0x1000).unwrap(), 0x1000);
	let top = mmap_offset(0x8000_0000);
	if size_of::<libc::off_t>() == 4 {
		assert_eq!(top.unwrap_err().kind(), io::ErrorKind::InvalidData);
	} else {
		assert_eq!(top.unwrap().to_string(), "2147483648");
	}
}
