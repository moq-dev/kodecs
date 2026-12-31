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
	let echo = dsp.echo.as_mut().unwrap();
	echo.paths[0].shift(2);
	echo.cancellers[0].restart(&mut echo.paths);
	// It has yet to learn an echo.
	assert!(!echo.cancellers[0].healthy());
}

fn silent_path() -> Vec<Path> {
	let mut paths = bytemuck::zeroed_vec::<Path>(1);
	paths[0].init();
	paths
}

/// As the processor makes one, which the kernel's own way to start over has to match.
fn new_canceller() -> Vec<Canceller> {
	let mut cancellers = bytemuck::zeroed_vec::<Canceller>(1);
	cancellers[0].init();
	cancellers
}

/// After a block that overflows, the canceller goes on bit for bit as a new one does, whatever it had learned.
#[test]
fn canceller_starts_over_after_an_overflow() {
	// Three blocks after the filters' end was last measured, which is every 24 blocks.
	const OVERFLOW: u32 = 97;
	for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e10, f32::MAX] {
		let mut seed = 1_u32;
		let mut random = || {
			seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
			seed as i32 as f32 / 2_147_483_648.0
		};
		let mut renders = bytemuck::zeroed_vec::<Render>(1);
		let (mut paths, mut canceller) = (silent_path(), new_canceller());
		let canceller = &mut canceller[0];
		let mut past = [0.0; 2080];
		let (mut fresh, mut found) = (None, false);
		for frame in 0..200 {
			// First an echo far louder than render that outlasts the filters, and then one as in a room.
			let (size, gain, tail) = if frame <= OVERFLOW {
				(0.01, 1e7, 0.7e7)
			} else {
				(0.25, 0.5, 0.0)
			};
			let low: [f32; 160] = std::array::from_fn(|_| size * random());
			past.copy_within(160.., 0);
			past[1920..].copy_from_slice(&low);
			assert!(renders[0].push(&low));
			let written = if frame <= OVERFLOW { frame + 1 } else { frame - OVERFLOW };
			renders[0].view(160 * written);
			// Once the echo is found, someone talks, whom an estimate that is too high would mute.
			let near = if frame > OVERFLOW + 5 { 0.1 } else { 0.001 };
			let mut bands: [f32; 160] =
				std::array::from_fn(|i| gain * past[i + 1840] + tail * past[i + 160] + near * random());
			if frame == OVERFLOW {
				// The second of the frame's two blocks, so that a new canceller starts on a frame.
				bands[100] = bad;
				assert!(canceller.cancel(&mut paths, &renders, &mut bands, false));
				assert_eq!(bands[100].to_bits(), bad.to_bits(), "a recovery passes {bad} on");
				fresh = Some((silent_path(), new_canceller()));
				renders = bytemuck::zeroed_vec(1);
				past.fill(0.0);
				continue;
			}
			let mut expected = bands;
			assert!(canceller.cancel(&mut paths, &renders, &mut bands, false));
			if let Some((paths, fresh)) = &mut fresh {
				let fresh = &mut fresh[0];
				assert!(fresh.cancel(paths, &renders, &mut expected, false));
				let state = |x: &Canceller, bands: &[f32; 160]| {
					let levels = x.levels();
					let levels = [levels.capture, levels.residual, levels.echo, levels.render];
					(x.healthy(), levels.map(f32::to_bits), bands.map(f32::to_bits))
				};
				assert!(bands.iter().all(|x| x.is_finite()));
				assert!(
					state(canceller, &bands) == state(fresh, &expected),
					"{bad} frame {frame}: {} went out for {}",
					bands.iter().map(|x| x * x).sum::<f32>(),
					expected.iter().map(|x| x * x).sum::<f32>()
				);
				found |= canceller.healthy();
			}
		}
		assert!(found, "{bad}: the echo was not found again");
	}
}
