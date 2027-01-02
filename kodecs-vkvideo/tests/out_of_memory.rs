//! Fail each portable allocation once. Every Rattle core entry point must report OOM cleanly.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
	static REMAINING: Cell<Option<usize>> = const { Cell::new(None) };
}

struct Failing;

// SAFETY: Requests are forwarded unchanged to System or fail with null.
unsafe impl GlobalAlloc for Failing {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		match REMAINING.get() {
			Some(0) => {
				REMAINING.set(None);
				return std::ptr::null_mut();
			}
			Some(left) => REMAINING.set(Some(left - 1)),
			None => {}
		}
		// SAFETY: The caller supplied a valid layout.
		unsafe { System.alloc(layout) }
	}

	unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
		// SAFETY: Every successful allocation came from System.
		unsafe { System.dealloc(ptr, layout) }
	}
}

#[global_allocator]
static ALLOCATOR: Failing = Failing;

#[cfg(feature = "fuzz")]
#[test]
fn portable_core_reports_every_oom() {
	use kodecs_vkvideo::{Codec, Error, fuzz::OomFixture};
	for codec in [Codec::H264, Codec::H265] {
		let fixture = OomFixture::new(codec);
		for operation in ["encode", "predict", "replace"] {
			for skip in 0.. {
				let arm = || REMAINING.set(Some(skip));
				let result = match operation {
					"encode" => {
						arm();
						fixture.encode()
					}
					"predict" => fixture.decode(arm, false),
					"replace" => fixture.decode(arm, true),
					_ => unreachable!(),
				};
				if REMAINING.take().is_some() {
					result.unwrap();
					assert!(skip > 0, "{codec:?} {operation} performed no fallible allocations");
					break;
				}
				assert!(
					matches!(result, Err(Error::OutOfMemory)),
					"{codec:?} {operation} allocation {skip} returned {result:?}"
				);
			}
		}
	}
}

#[test]
fn zero_alloc_validation_succeeds_under_zero_budget() {
	use std::num::{NonZeroU32, NonZeroU64};
	let n = |v| NonZeroU32::new(v).unwrap();
	let frame = [0u8; 24];
	REMAINING.set(Some(0));
	let cfg = kodecs_vkvideo::Config::new(
		kodecs_vkvideo::Codec::H264,
		n(1280),
		n(720),
		kodecs_vkvideo::FrameRate::new(n(30), n(1)),
		kodecs_vkvideo::RateControl::cbr(NonZeroU64::new(3_000_000).unwrap()),
	)
	.unwrap();
	let qp = kodecs_vkvideo::Qp::new(10, 40).unwrap();
	let nv12 = kodecs_vkvideo::Nv12Frame::packed(&frame, 4, 4).unwrap();
	let remaining = REMAINING.take();
	assert_eq!(remaining, Some(0));
	assert_eq!((cfg.width.get(), qp.min(), nv12.y_stride), (1280, 10, 4));
}
