//! Run a fixed number of capture quanta for the standalone WASM size and speed probe.
#![forbid(unsafe_code)]

use kodecs_aec::{AudioProcessor, Channels, Config, FrameRate, Stream};

fn sample(at: usize) -> f32 {
	let mut state = (at as u32).wrapping_add(0x9e37_79b9);
	state ^= state >> 16;
	state = state.wrapping_mul(0x7feb_352d);
	state ^= state >> 15;
	state = state.wrapping_mul(0x846c_a68b);
	state ^= state >> 16;
	(state as i32 as f32) / i32::MAX as f32 * 0.2
}

fn main() {
	let stream = Stream::new(FrameRate::Khz48, Channels::Mono);
	let mut processor = AudioProcessor::new(Config::render(stream).capture(stream)).unwrap();
	let mut render = [0.0; 480];
	let mut capture = [0.0; 480];
	for frame in 0..2_000 {
		for (offset, (render, capture)) in render.iter_mut().zip(capture.iter_mut()).enumerate() {
			let at = frame * 480 + offset;
			*render = sample(at);
			*capture = if at >= 960 { sample(at - 960) * 0.35 } else { 0.0 };
		}
		processor.process_render(&[&render]).unwrap();
		processor.process_capture(&mut [&mut capture]).unwrap();
	}
}
