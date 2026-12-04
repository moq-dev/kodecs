#![no_main]

use kodecs_h264::fuzz::{Memory, kernels};
use libfuzzer_sys::fuzz_target;

/// One buffer between two inaccessible pages, so the assembly kernels, which AddressSanitizer
/// cannot instrument, fault on any access outside it too.
struct Guarded {
	map: *mut u8,
	size: usize,
}

impl Guarded {
	const fn new() -> Self {
		Self {
			map: core::ptr::null_mut(),
			size: 0,
		}
	}

	fn unmap(&mut self) {
		if !self.map.is_null() {
			// SAFETY: `map` and `size` are a mapping `place` made, and no slice into it outlives
			// the `&mut self` it borrowed.
			let unmapped = unsafe { libc::munmap(self.map.cast(), self.size) };
			assert_eq!(unmapped, 0, "munmap failed");
			self.map = core::ptr::null_mut();
		}
	}
}

impl Memory for Guarded {
	fn place(&mut self, bytes: &[u8], at_start: bool) -> &mut [u8] {
		self.unmap();
		// SAFETY: sysconf has no preconditions.
		let page = usize::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).expect("a page size");
		let inner = bytes.len().div_ceil(page).max(1) * page;
		self.size = inner + 2 * page;
		// SAFETY: a fresh anonymous mapping, inaccessible until the mprotect below.
		let map = unsafe {
			libc::mmap(
				core::ptr::null_mut(),
				self.size,
				libc::PROT_NONE,
				libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
				-1,
				0,
			)
		};
		assert_ne!(map, libc::MAP_FAILED, "mmap failed");
		self.map = map.cast();
		// SAFETY: the pages between the two guards lie inside the mapping.
		let protected = unsafe {
			libc::mprotect(
				map.cast::<u8>().add(page).cast(),
				inner,
				libc::PROT_READ | libc::PROT_WRITE,
			)
		};
		assert_eq!(protected, 0, "mprotect failed");
		let offset = if at_start { page } else { page + inner - bytes.len() };
		// SAFETY: `offset..offset + len` lies in the readable and writable pages, and the slice
		// borrows `self`, so `unmap` cannot run while it lives.
		let buf = unsafe { core::slice::from_raw_parts_mut(self.map.add(offset), bytes.len()) };
		buf.copy_from_slice(bytes);
		buf
	}
}

impl Drop for Guarded {
	fn drop(&mut self) {
		self.unmap();
	}
}

fuzz_target!(|data: &[u8]| kernels(data, &mut [Guarded::new(), Guarded::new(), Guarded::new()]));
