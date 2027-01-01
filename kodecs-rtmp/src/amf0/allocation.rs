//! Allocation accounting and failure injection for synchronous tests and the `amf0` fuzz target.
//!
//! A binary opts in by registering [`Counting`] as its `#[global_allocator]`: this crate's unit
//! tests do below, and the `fuzz/` target does too.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
	#[cfg(test)]
	static FAIL_NEXT: Cell<bool> = const { Cell::new(false) };
	static USAGE: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
}

/// A global allocator that forwards to [`System`] and tracks the live and peak bytes of
/// threads measuring a receive path.
pub struct Counting;

// All memory operations still use System. Const TLS keeps accounting from
// allocating recursively and isolates concurrent tests on other threads.
#[expect(
	unsafe_code,
	reason = "GlobalAlloc is an unsafe trait, and no safe API counts allocations"
)]
unsafe impl GlobalAlloc for Counting {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		#[cfg(test)]
		if FAIL_NEXT.try_with(|fail| fail.replace(false)).unwrap_or(false) {
			return std::ptr::null_mut();
		}
		let ptr = unsafe { System.alloc(layout) };
		if !ptr.is_null() {
			let _ = USAGE.try_with(|usage| {
				if let Some((live, peak)) = usage.get() {
					let live = live + layout.size();
					usage.set(Some((live, peak.max(live))));
				}
			});
		}
		ptr
	}

	unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
		let _ = USAGE.try_with(|usage| {
			if let Some((live, peak)) = usage.get() {
				usage.set(Some((live.saturating_sub(layout.size()), peak)));
			}
		});
		unsafe { System.dealloc(ptr, layout) }
	}
}

#[cfg(test)]
#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Refuse the next allocation on this thread, and verify the operation attempted one.
#[cfg(test)]
pub(crate) fn fail_next<T>(run: impl FnOnce() -> T) -> T {
	FAIL_NEXT.set(true);
	let result = run();
	assert!(!FAIL_NEXT.replace(false), "no allocation attempted");
	result
}

/// Run `run`, returning the peak heap it held on this thread. Not reentrant.
pub(crate) fn measure<T>(run: impl FnOnce() -> T) -> (T, usize) {
	USAGE.with(|usage| usage.set(Some((0, 0))));
	let result = run();
	let (_, peak) = USAGE.with(|usage| usage.replace(None).unwrap());
	(result, peak)
}

/// Data messages reach the driver undecoded, and AMF3 ones are skipped, so neither costs more
/// than its bytes however many values they pack.
#[test]
fn dense_script_data_materializes_no_values() {
	use crate::chunk_io::ChunkSerializer;
	use crate::messages::MessagePayload;
	use std::time::Duration;
	for length in [65536, 1048576] {
		for type_id in [15, 18] {
			let payload = MessagePayload {
				type_id,
				message_stream_id: 1,
				data: vec![5; length].into(),
				..MessagePayload::new()
			};
			let bytes = ChunkSerializer::default().serialize(&payload, false).unwrap();
			let raised = usize::from(type_id == 18);
			let mut publisher = crate::server::test::greeted_publisher();
			let (messages, peak) = measure(|| {
				publisher.io().read(&bytes).unwrap();
				std::iter::from_fn(|| publisher.poll_message(Duration::ZERO).unwrap()).count()
			});
			assert_eq!(messages, raised);
			assert!(peak <= 4 * length, "server allocated {peak} bytes for {length}");
			let mut player = crate::client::test::greeted_player();
			let (messages, peak) = measure(|| {
				player.io().read(&bytes).unwrap();
				std::iter::from_fn(|| player.poll_message(Duration::ZERO).unwrap()).count()
			});
			assert_eq!(messages, raised);
			assert!(peak <= 4 * length, "client allocated {peak} bytes for {length}");
		}
	}
}
