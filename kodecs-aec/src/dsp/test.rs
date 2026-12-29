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
