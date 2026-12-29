//! Common slice headers reuse no heap allocation after parameter sets are loaded.

use kodecs_h265::{Parser, Units};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
	static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

struct Counting;

// SAFETY: Every request is forwarded unchanged to the system allocator.
unsafe impl GlobalAlloc for Counting {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		ALLOCATIONS.with(|count| count.set(count.get().saturating_add(1)));
		// SAFETY: The caller supplies a valid layout.
		unsafe { System.alloc(layout) }
	}

	unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
		// SAFETY: The pointer and layout came from System above.
		unsafe { System.dealloc(ptr, layout) }
	}
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn common_slice_header_does_not_allocate() {
	let bytes = include_bytes!("data/main_64x64_bframes_10f.h265");
	let mut parser = Parser::new(1 << 20);
	let mut units = Units::new(bytes);
	let slice = loop {
		let nalu = units.next(1 << 20).unwrap().unwrap();
		match nalu.kind() {
			32 => {
				parser.parse_vps(&nalu).unwrap();
			}
			33 => {
				parser.parse_sps(&nalu).unwrap();
			}
			34 => {
				parser.parse_pps(&nalu).unwrap();
			}
			_ if nalu.is_slice() => break nalu,
			_ => {}
		}
	};

	let before = ALLOCATIONS.with(Cell::get);
	for _ in 0..8 {
		parser.parse_slice(&slice).unwrap();
	}
	assert_eq!(ALLOCATIONS.with(Cell::get), before);
}
