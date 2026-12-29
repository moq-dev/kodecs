//! The first NVENC session of a process, dropped before the second. Keep this the only test here: a
//! session opened earlier in the process, or by a test beside it, would be the first instead.

use std::{num::NonZeroU32, thread, time::Duration};

use kodecs_nvenc::{
	cuda::{self, Size},
	encode::{Codec, Color, Config, Encoder, Framerate, Profile, Rate},
};

#[test]
#[ignore = "requires an NVIDIA GPU with NVENC and its driver"]
fn the_first_encoder_can_close_before_the_second() {
	let cuda = cuda::open(0).expect("an NVIDIA GPU");
	let rate = Rate::Constant {
		bitrate: NonZeroU32::new(1_000_000).unwrap(),
		buffer: NonZeroU32::new(100_000).unwrap(),
	};
	let codec = Codec::H264(Profile::High);
	let config = Config::new(
		codec,
		Size::new(320, 240),
		Framerate::new(NonZeroU32::new(30).unwrap(), NonZeroU32::new(1).unwrap()),
		rate,
		Color::BT601,
	);
	let first = Encoder::open(&cuda, &config).unwrap();
	let _second = Encoder::open(&cuda, &config).unwrap();
	drop(first);
	// The driver reads the first session about a second after it opened, and reports nothing to wait
	// on. Freed memory may still be readable, so preload an allocator that unmaps it to be sure.
	thread::sleep(Duration::from_millis(2500));
}
