//! The processor's large DSP state is heap-backed and can start on a small worker stack.

use kodecs_aec::{AudioProcessor, Channels, Config, FrameRate, Stream};

#[test]
fn processor_fits_a_small_worker_stack() {
	std::thread::Builder::new()
		.stack_size(256 * 1024)
		.spawn(|| {
			let stream = Stream::new(FrameRate::Khz48, Channels::Stereo);
			let mut processor = AudioProcessor::new(Config::render(stream).capture(stream)).unwrap();
			let mut left = [0.0; 480];
			let mut right = [0.0; 480];
			processor.process_render(&[&left, &right]).unwrap();
			processor.process_capture(&mut [&mut left, &mut right]).unwrap();
		})
		.unwrap()
		.join()
		.unwrap();
}
