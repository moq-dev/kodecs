//! Fail each portable allocation once. No partial frame or parameter update may escape.
use kodecs_videotoolbox::{AccessUnit, Codec, EncodedFrame, Error, ParameterSets};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

#[path = "data/sps.rs"]
mod sps;

thread_local! {
	static REMAINING: Cell<Option<usize>> = const { Cell::new(None) };
}

struct Failing;

// SAFETY: Requests are forwarded unchanged to System or fail with null. The
// default realloc uses alloc, leaving the original block intact on failure.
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

fn each<S, T: std::fmt::Debug>(setup: impl Fn() -> S, run: impl Fn(S) -> Result<T, Error>) {
	for skip in 0.. {
		let input = setup();
		REMAINING.set(Some(skip));
		let result = run(input);
		if REMAINING.take().is_some() {
			result.unwrap();
			assert!(skip > 0);
			return;
		}
		assert_eq!(result.unwrap_err(), Error::OutOfMemory, "allocation {skip}");
	}
}

#[test]
fn whole_samples() {
	let codec = Codec::H264;
	let annex = [0, 0, 1, 0x67, 1, 0, 0, 1, 0x68, 0xe0, 0, 0, 1, 0x65, 1];
	each(|| (), |()| AccessUnit::parse(codec, &annex));
	let unit = AccessUnit::parse(codec, &annex).unwrap();
	each(|| (), |()| unit.parameters.ordered());
	each(
		|| (),
		|()| EncodedFrame::from_sample(&unit.parameters, &unit.sample, 4, 0),
	);
}

#[test]
fn sequences() {
	// Both the strict parse and the damaged-VUI metadata path must propagate OOM.
	for (codec, raw, at, mask) in [(Codec::H264, sps::AVC_SPS, 4, 1), (Codec::H265, sps::HEVC_SPS, 27, 16)] {
		let annex = [&[0, 0, 1][..], raw].concat();
		each(|| (), |()| AccessUnit::parse(codec, &annex));
		let mut damaged = raw.to_vec();
		damaged[at] ^= mask;
		for nal in [raw, &damaged] {
			let sets = ParameterSets::from_nals(codec, [nal]).unwrap();
			each(|| (), |()| sets.sequence());
		}
	}
}

#[test]
fn update_is_atomic() {
	let read = |nals: &[&[u8]]| ParameterSets::from_nals(Codec::H265, nals.iter().copied()).unwrap();
	let old = read(&[&[64, 1, 1], &[66, 1, 2], &[68, 1, 0x80], &[78, 1, 1]]);
	let new = read(&[&[66, 1, 3], &[68, 1, 0x40], &[68, 1, 0x60]]);
	each(
		|| (old.clone(), new.clone()),
		|(mut sets, new)| {
			let result = sets.update(new);
			if result.is_err() {
				assert_eq!(sets, old);
			}
			result
		},
	);
}

#[test]
fn damaged_first_header_rejects_before_any_allocation() {
	for (codec, first, suffix, reason) in [
		(
			Codec::H264,
			&[0xe5, 1][..],
			&[0, 0, 1, 0x41, 1][..],
			"invalid NAL header or missing payload",
		),
		(
			Codec::H265,
			&[0x02, 0, 1][..],
			&[0, 0, 1, 2, 1, 4][..],
			"invalid Annex B",
		),
	] {
		let mut input = vec![0, 0, 0, 0, 1];
		input.extend_from_slice(first);
		input.extend(suffix.repeat(4096));
		input.extend([0, 0]);
		REMAINING.set(Some(0));
		let result = AccessUnit::parse(codec, &input);
		let remaining = REMAINING.take();
		assert_eq!(remaining, Some(0));
		assert_eq!(result.unwrap_err(), Error::Bitstream(reason));
	}
}
