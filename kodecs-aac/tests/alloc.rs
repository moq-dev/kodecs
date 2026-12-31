//! Coding allocates nothing once an encoder or decoder is there, and both fit a small stack.

use kodecs_aac::{ChannelLayout, Decoder, Encoder, SampleRate};
use std::{
	alloc::{GlobalAlloc, Layout, System},
	cell::Cell,
};

/// Counts this thread's allocations, so that tests on other threads don't disturb the count.
struct Counting;

thread_local! {
	static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: every call forwards to `System` unchanged. The count is a side effect, and `realloc` comes down to `alloc`.
unsafe impl GlobalAlloc for Counting {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		ALLOCATIONS.with(|count| count.set(count.get() + 1));
		// SAFETY: the caller upholds `alloc`'s contract, which `System` shares.
		unsafe { System.alloc(layout) }
	}

	unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
		// SAFETY: `ptr` came from `alloc` above, which is `System`'s.
		unsafe { System.dealloc(ptr, layout) }
	}
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn run() {
	let mut encoder = Encoder::new(SampleRate::Hz48000, ChannelLayout::Surround71, 512_000).unwrap();
	let mut decoder = Decoder::new(&encoder.config()).unwrap();
	let mut samples = vec![0.0; 8 * 1024];
	let mut planar = vec![0.0; 8 * 1024];
	let mut unit = vec![0; encoder.max_packet_len()];
	let mut noise = 1u32;
	let before = ALLOCATIONS.with(Cell::get);
	for frame in 0..24 {
		// Silence, then an attack, so that all windows come up.
		for (i, it) in samples.iter_mut().enumerate() {
			noise = noise.wrapping_mul(0x915f_77f5).wrapping_add(1);
			let loud = frame % 6 == 3 && i > 5 * 1024 || frame % 6 > 3;
			*it = if loud {
				(noise as i32) as f32 / 2.0f32.powi(33)
			} else {
				0.0
			};
		}
		if frame % 7 == 6 {
			encoder.set_bitrate(256_000 + 8000 * frame).unwrap();
		}
		let length = if frame % 2 == 0 {
			encoder.encode_interleaved(&samples, &mut unit).unwrap()
		} else {
			for (i, it) in samples.iter().enumerate() {
				planar[i % 8 * 1024 + i / 8] = *it;
			}
			let (planes, _) = planar.as_chunks::<1024>();
			let planes: [&[f32]; 8] = std::array::from_fn(|it| &planes[it][..]);
			encoder.encode_planar(&planes, &mut unit).unwrap()
		};
		decoder.decode_interleaved(&unit[..length], &mut samples).unwrap();
	}
	encoder.reset();
	decoder.reset();
	assert_eq!(ALLOCATIONS.with(Cell::get), before);
}

#[test]
fn coding_reuses_its_buffers_on_a_small_stack() {
	// Keep the worker stack small enough for browser and embedded hosts. Debug builds take more than release ones do.
	std::thread::Builder::new()
		.stack_size(256 * 1024)
		.spawn(run)
		.unwrap()
		.join()
		.unwrap();
}
