//! Run the complete render and capture pipeline for a short synthetic call.

use kodecs_aec::{AudioProcessor, Channels, Config, FrameRate, Stream};

fn noise(sample: usize) -> f32 {
	let mut state = (sample as u32).wrapping_add(0x9e37_79b9);
	state ^= state >> 16;
	state = state.wrapping_mul(0x7feb_352d);
	state ^= state >> 15;
	state = state.wrapping_mul(0x846c_a68b);
	state ^= state >> 16;
	(state as i32 as f32) / i32::MAX as f32
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
	let stream = Stream::new(FrameRate::Khz48, Channels::Mono);
	let mut processor = AudioProcessor::new(Config::render(stream).capture(stream))?;

	let mut render = [0.0; 480];
	let mut capture = [0.0; 480];
	for frame in 0..100 {
		for (sample, (render, capture)) in render.iter_mut().zip(capture.iter_mut()).enumerate() {
			let at = frame * 480 + sample;
			let phase = at as f32 / 48_000.0;
			let speaker = noise(at) * 0.2;
			*render = speaker;
			// The delayed broadband echo and changing near-end signal pass through every stage.
			let echo = if at >= 960 { noise(at - 960) * 0.35 } else { 0.0 };
			let near = (std::f32::consts::TAU * 220.0 * phase).sin()
				* (0.35 + 0.55 * (std::f32::consts::TAU * 2.0 * phase).sin());
			*capture = echo + near;
		}

		processor.process_render(&[&render])?;
		let telemetry = processor.process_capture(&mut [&mut capture])?;
		if frame % 10 == 0 {
			println!(
				"frame {frame}: ERLE {:.1} dB, delay {:.1} ms, ERL {:.1} dB, saturated {}",
				telemetry.erle_db, telemetry.delay_ms, telemetry.echo_return_loss_db, telemetry.saturated,
			);
		}
	}

	Ok(())
}
