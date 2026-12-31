//! Checks on stream state that the public API does not show.
#![forbid(unsafe_code)]
use super::*;

#[test]
fn filter_state_reaches_zero_after_a_signal() {
	for rate in [FrameRate::Khz16, FrameRate::Khz32, FrameRate::Khz48] {
		let n = rate.frame_samples();
		let mut dsp = AudioProcessor::new(
			Config::render(Stream::new(rate, Channels::Mono)).capture(Stream::new(rate, Channels::Mono)),
		)
		.unwrap();
		let mut mic = vec![0.5; n];
		dsp.process_capture(&mut [&mut mic]).unwrap();
		// Each frame of silence shrinks a pole's memory to 0.023, so about 10 reach 1e-15.
		// Without the flush, a subnormal is still there after 100 seconds.
		let mut settled = None;
		for frame in 0..50 {
			mic.fill(0.0);
			dsp.process_capture(&mut [&mut mic]).unwrap();
			let bank = &dsp.capture_banks[0];
			let state = || bank.analysis.iter().chain(&bank.synthesis).chain(&dsp.limiter.state);
			assert!(
				state().chain(&mic).all(|x| !x.is_subnormal()),
				"{rate:?} frame {frame} has a subnormal"
			);
			let zero = bank
				.analysis
				.iter()
				.chain(&bank.synthesis)
				.chain(&mic)
				.all(|x| x.to_bits() == 0);
			if zero {
				settled.get_or_insert(frame);
			} else {
				assert_eq!(settled, None, "{rate:?} left zero in frame {frame}");
			}
		}
		let settled = settled.unwrap_or_else(|| panic!("{rate:?} never settled"));
		assert!(settled < 20, "{rate:?} took {settled} frames");
	}
}

#[test]
fn limiter_gain_is_positive_and_finite_through_the_knee_and_at_full_range() {
	let mut state = [0.0; 98];
	state[96..].fill(1.0);
	let knee = 0.90_f32.to_bits();
	let peaks = [0, 1, knee - 1, knee, knee + 1, 1.0_f32.to_bits(), f32::MAX.to_bits()]
		.into_iter()
		.chain((1..255).map(|e| e << 23));
	for bits in peaks {
		let peak = f32::from_bits(bits);
		let mut left = [peak; 16];
		let mut right = [-peak; 16];
		assert_eq!(crate::api::limit(&mut left, &mut right, &mut state), peak > 0.90);
		for &gain in &state[96..] {
			assert!(gain > 0.0 && gain <= 1.0, "peak {peak}, gain {gain}");
		}
		assert!(left.iter().chain(&right).all(|x| x.is_finite()));
	}
}

/// Two bands of one frame, small enough for Miri.
#[test]
fn one_frame_splits_into_bands() {
	let input: [f32; 320] = std::array::from_fn(|i| if i / 8 % 2 == 0 { 0.5 } else { -0.5 });
	let mut bank = BandSplitter::new(FrameRate::Khz32);
	let mut storage = [0.0; 320];
	let bands = bank.split(&input, &mut storage).unwrap();
	let mut output = [0.0; 320];
	bank.synthesize(&bands, &mut output).unwrap();
	assert!(output.iter().any(|&x| x != 0.0));
}

/// The state a processor allocates zeroed takes a frame, moves, and starts over.
#[test]
fn filters_move_and_restart() {
	let stream = Stream::new(FrameRate::Khz16, Channels::Mono);
	let mut dsp = AudioProcessor::new(Config::render(stream).capture(stream)).unwrap();
	dsp.process_render(&[&[0.25; 160]]).unwrap();
	dsp.paths[0].shift(2);
	dsp.cancellers[0].restart(&mut dsp.paths);
	// It has yet to learn an echo.
	assert!(!dsp.cancellers[0].healthy());
}
