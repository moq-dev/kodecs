//! Calls as extreme as the processor takes, and the clean call after them.
#![forbid(unsafe_code)]
use kodecs_aec::{AudioProcessor, Channels, Config, Error, FrameRate, Stream};
use kodecs_aec_harness::scene::{Random, call_with, convolve, decibels, mix, power, room, speech};

const FRAME: usize = 160;

fn noise(random: &mut Random, size: f32) -> [f32; FRAME] {
	std::array::from_fn(|_| (random.signed() * f64::from(size)) as f32)
}

/// Teach the filters an echo far louder than render, then raise render to the most that is taken, so that
/// their estimate overflows. Frames that aren't finite come in between, and are refused.
fn overflow(dsp: &mut AudioProcessor, quiet: f32) {
	let mut random = Random::new(3);
	for frame in 0..80 {
		let (render, capture) = if frame < 40 { (quiet, 0.9) } else { (65536.0, 65536.0) };
		for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
			let mut plane = [0.0; FRAME];
			plane[frame] = bad;
			assert_eq!(dsp.process_render(&[&plane]), Err(Error::NonFinite));
			assert_eq!(dsp.process_capture(&mut [&mut plane]), Err(Error::NonFinite));
		}
		dsp.process_render(&[&noise(&mut random, render)]).unwrap();
		let mut mic = noise(&mut random, capture);
		dsp.process_capture(&mut [&mut mic]).unwrap();
		assert!(mic.iter().all(|x| x.is_finite()));
	}
}

#[test]
fn clean_speech_returns_after_an_overflow() {
	let render = speech(1, 16000, 16000 * 5, 0.1);
	let near = speech(9, 16000, 16000 * 5, 0.1);
	let capture = mix(&[&convolve(&render, &room(4, 16000, 320, 0.05, 0.5)), &near]);
	let stream = Stream::new(FrameRate::Khz16, Channels::Mono);
	for limiter in [false, true] {
		let mut config = Config::render(stream).capture(stream);
		config.limiter = limiter;
		config.agc = false;
		config.noise_suppression = false;
		let run = |dsp| call_with(dsp, FrameRate::Khz16, &[&render], &[&capture], |_| 1);
		let fresh = run(AudioProcessor::new(config).unwrap());
		for quiet in [1e-3, 1e-2, 1e-1] {
			let mut dsp = AudioProcessor::new(config).unwrap();
			overflow(&mut dsp, quiet);
			let after = run(dsp);
			assert!(after.output[0].iter().all(|x| x.is_finite()));
			// Such loud render counts as echo until it is forgotten, which takes about two seconds.
			let late = 3 * 16000..;
			let level = decibels(power(&after.output[0][late.clone()]), power(&fresh.output[0][late]));
			assert!(level.abs() < 1.0, "limiter {limiter}, render {quiet}: {level} dB");
			let erle = [&after, &fresh].map(|call| call.telemetry.last().unwrap().erle_db);
			assert!(
				(erle[0] - erle[1]).abs() < 1.0,
				"limiter {limiter}, render {quiet}: {erle:?} dB"
			);
		}
	}
}
