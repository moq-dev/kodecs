//! Parameter-set queries and common slice headers allocate nothing once parameter sets are loaded.

use kodecs_h265::{Parser, Point, SpsMetadata, Units};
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

#[test]
fn parameter_set_queries_borrow_hrd_buffers() {
	let bytes = include_bytes!("data/main_200x130_wpp_slices_5f.h265");
	let mut parser = Parser::new(bytes.len());
	let mut units = Units::new(bytes);
	let mut metadata = None;
	let pps = loop {
		let nalu = units.next(bytes.len()).unwrap().unwrap();
		match nalu.kind() {
			33 => {
				parser.parse_sps(&nalu).unwrap();
				metadata = Some(SpsMetadata::parse(&nalu).unwrap());
			}
			34 => break parser.parse_pps(&nalu).unwrap(),
			_ => {}
		}
	};
	let pps = parser.pps(pps).unwrap();
	let sps = parser.sps(pps.seq_parameter_set_id).unwrap();
	let metadata = metadata.unwrap();
	let hrd = sps.vui.as_ref().unwrap().hrd.as_ref().unwrap();
	assert!(!hrd.sub_layers[0].as_ref().unwrap().nal.is_empty());

	let before = ALLOCATIONS.with(Cell::get);
	let rect = sps.visible_rectangle();
	assert_eq!(rect.max, Point { x: 200, y: 130 });
	assert_eq!(metadata.visible_rectangle(), rect);
	assert_eq!(sps.max_dpb_size(), 16);
	assert_eq!(pps.scaling_lists(&sps), None);
	assert_eq!(ALLOCATIONS.with(Cell::get), before);
}
