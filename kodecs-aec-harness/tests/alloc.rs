//! Processing allocates nothing after construction, in any state of the canceller. Only this binary
//! installs the counter.
use kodecs_aec::{AudioProcessor, Channels, Config, Error, FrameRate, Stream};
use kodecs_aec_harness::scene::{convolve, room, speech};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
	static COUNT: Cell<usize> = const { Cell::new(0) };
}

struct Counting;

// SAFETY: Forward each request unchanged. The const TLS cell does not allocate.
unsafe impl GlobalAlloc for Counting {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		let _ = COUNT.try_with(|count| count.set(count.get() + 1));
		// SAFETY: the caller supplies a valid layout.
		unsafe { System.alloc(layout) }
	}
	unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
		// SAFETY: this is the pointer and layout allocated through System above.
		unsafe { System.dealloc(ptr, layout) }
	}
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn no_quantum_allocates() {
	let far = speech(1, 48000, 2 * 48000, 0.1);
	// The delay jumps after a second, and the canceller realigns.
	let (near, late) = (room(4, 48000, 960, 0.02, 0.5), room(4, 48000, 9600, 0.02, 0.5));
	let (near, late) = (convolve(&far, &near), convolve(&far, &late));
	let stream = Stream::new(FrameRate::Khz48, Channels::Stereo);
	let mut dsp = AudioProcessor::new(Config::render(stream).capture(stream)).unwrap();
	let before = COUNT.get();
	let mut delays = [0.0; 2];
	for (i, x) in far.as_chunks::<480>().0.iter().enumerate() {
		let echo = if i < 100 { &near } else { &late };
		let mut left = [0.0; 480];
		left.copy_from_slice(&echo[480 * i..][..480]);
		let mut right = left;
		dsp.process_render(&[x, x]).unwrap();
		left[0] += f32::from(u8::from(i % 50 == 0));
		delays[i / 100] = dsp.process_capture(&mut [&mut left, &mut right]).unwrap().delay_ms;
	}
	dsp.reset();
	assert_eq!(COUNT.get(), before);
	assert!(delays[0] < 30.0 && delays[1] > 190.0, "{delays:?}");
}

#[test]
fn only_echo_cancellation_allocates() {
	let stream = Stream::new(FrameRate::Khz48, Channels::Stereo);
	let mut config = Config::render(stream).capture(stream);
	config.echo_cancellation = false;
	let before = COUNT.get();
	let mut dsp = AudioProcessor::new(config).unwrap();
	dsp.process_render(&[&[0.1; 480], &[0.1; 480]]).unwrap();
	dsp.process_capture(&mut [&mut [0.1; 480], &mut [0.1; 480]]).unwrap();
	assert_eq!(COUNT.get(), before);
}

#[test]
fn invalid_levels_fail_before_allocation_even_for_bypassed_stages() {
	let stream = Stream::new(FrameRate::Khz48, Channels::Stereo);
	let mut config = Config::render(stream).capture(stream);
	config.noise_suppression = false;
	config.agc = false;
	for (bad, expected) in [
		(f32::NAN, Error::NonFinite),
		(f32::INFINITY, Error::NonFinite),
		(-0.1, Error::OutOfRange),
		(1.1, Error::OutOfRange),
	] {
		for (strength, target) in [(bad, 1.0), (0.0, bad)] {
			config.noise_suppression_aggressiveness = strength;
			config.agc_target_level = target;
			let before = COUNT.get();
			assert_eq!(AudioProcessor::new(config).err(), Some(expected));
			assert_eq!(COUNT.get(), before);
		}
	}
}
