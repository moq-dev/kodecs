//! The counting allocator every binary that runs a fuzz target registers: the replay test, and
//! each shim in `fuzz/fuzz_targets/`.

use std::alloc::{GlobalAlloc, Layout, System};

struct Counting;

// SAFETY: counting only. Every call forwards to the system allocator unchanged, and
// neither counter allocates.
unsafe impl GlobalAlloc for Counting {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		kodecs_mpegts::fuzz::allocated(layout.size());
		// SAFETY: forwards the caller's contract to the system allocator.
		unsafe { System.alloc(layout) }
	}

	unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
		kodecs_mpegts::fuzz::freed(layout.size());
		// SAFETY: forwards the caller's contract to the system allocator.
		unsafe { System.dealloc(ptr, layout) }
	}
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;
