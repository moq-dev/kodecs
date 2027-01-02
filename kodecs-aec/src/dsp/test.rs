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
	let echo = &mut dsp.echo;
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

// The previous Rust driver is the oracle for ordering, state and telemetry.
// Each generated kernel is called separately, as it was before the port.
impl EchoStage {
	/// Record one valid frame of render.
	fn hear(&mut self, input: &[&[f32]]) -> Result<(), Error> {
		let mut scratch = [0.0; 480];
		for (plane, (bank, render)) in input.iter().zip(self.banks.iter_mut().zip(&mut self.renders)) {
			let bands = &mut scratch[..plane.len()];
			kernel(api::analyze(plane, bands, &mut bank.analysis, false))?;
			kernel(render.push(&bands[..160]))?;
		}
		Ok(())
	}

	/// Cancel one frame in place, whose channels have `n` samples each in contiguous bands.
	fn cancel(&mut self, bands: &mut [f32], n: usize, clipped: [bool; 2]) -> Result<(), Error> {
		let healthy = self.cancellers.iter().any(Canceller::healthy);
		let alignment = self.aligners[0].align(&self.renders, bands, n, healthy);
		for render in &mut self.renders {
			render.view(alignment.end);
		}
		if alignment.shift != 0 {
			for path in &mut self.paths {
				path.shift(alignment.shift);
			}
		}
		let paths = self.paths.chunks_exact_mut(self.renders.len());
		let channels = bands.chunks_exact_mut(n).zip(clipped);
		for ((canceller, paths), (bands, clipped)) in self.cancellers.iter_mut().zip(paths).zip(channels) {
			if alignment.reset {
				canceller.restart(paths);
			}
			kernel(canceller.cancel(paths, &self.renders, bands, clipped))?;
		}
		Ok(())
	}

	/// Everything but whether the limiter saturated.
	fn measure(&self) -> Telemetry {
		let mut telemetry = Telemetry {
			delay_ms: self.aligners[0].lag() as f32 / 16.0,
			..Telemetry::default()
		};
		let (mut capture, mut residual, mut echo, mut render) = (0.0, 0.0, 0.0, 0.0);
		for canceller in &self.cancellers {
			let levels = canceller.levels();
			capture += levels.capture;
			residual += levels.residual;
			echo += levels.echo;
			render += levels.render;
			telemetry.echo_saturated |= levels.saturated;
		}
		if echo > 0.0 {
			telemetry.erle_db = decibels(capture, residual);
			telemetry.echo_return_loss_db = decibels(render, echo);
		}
		telemetry
	}
}

#[test]
fn pipeline_matches_rust_driver() {
	let rates = [FrameRate::Khz16, FrameRate::Khz32, FrameRate::Khz48];
	let mut seed = 19_u32;
	let mut random = || {
		seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
		seed as i32 as f32 / 2147483648.0
	};
	for mask in 0..32 {
		let layout = |i: usize| {
			Stream::new(
				rates[i % 3],
				if i.is_multiple_of(2) {
					Channels::Mono
				} else {
					Channels::Stereo
				},
			)
		};
		let render = layout(mask / 2);
		let capture = layout(mask / 4);
		let mut config = Config::render(render).capture(capture);
		config.high_pass = mask & 1 != 0;
		config.echo_cancellation = mask & 2 != 0;
		config.noise_suppression = mask & 4 != 0;
		config.agc = mask & 8 != 0;
		config.limiter = mask & 16 != 0;
		let mut processor = AudioProcessor::new(config).unwrap();
		let mut echo = config
			.echo_cancellation
			.then(|| EchoStage::new(render, capture.channels).unwrap());
		let mut banks = [BandSplitter::new(capture.rate), BandSplitter::new(capture.rate)];
		let mut noise = [NoiseSuppressor::new(), NoiseSuppressor::new()];
		let mut gain = Agc2::new();
		let mut limiter = Limiter::new(capture.rate, capture.channels);
		let n = capture.rate.frame_samples();
		let count = capture.channels.count();
		for _ in 0..3 {
			let mut playback = [[0.0; 480]; 2];
			let mut want = [[0.0; 480]; 2];
			for x in playback.as_flattened_mut().iter_mut().chain(want.as_flattened_mut()) {
				*x = random();
			}
			let r = render.rate.frame_samples();
			let inputs = [&playback[0][..r], &playback[1][..r]];
			let input = &inputs[..render.channels.count()];
			processor.process_render(input).unwrap();
			if let Some(e) = &mut echo {
				e.hear(input).unwrap();
			}
			let mut got = want;
			let [l, r] = &mut got;
			let actual = processor
				.process_capture(&mut [&mut l[..n], &mut r[..n]][..count])
				.unwrap();
			if config.high_pass || config.noise_suppression || echo.is_some() {
				let mut scratch = [0.0; 960];
				let bands = &mut scratch[..n * count];
				for (i, channel) in bands.chunks_exact_mut(n).enumerate() {
					banks[i].analyze(&want[i][..n], channel, config.high_pass).unwrap();
				}
				if let Some(e) = &mut echo {
					e.cancel(bands, n, [api::clips(&want[0][..n]), api::clips(&want[1][..n])])
						.unwrap();
				}
				for (i, channel) in bands.chunks_exact_mut(n).enumerate() {
					if config.noise_suppression {
						noise[i].apply(capture.rate, channel).unwrap();
					}
					banks[i].combine(channel, &mut want[i][..n]).unwrap();
				}
			}
			let mut expected = echo.as_ref().map(EchoStage::measure).unwrap_or_default();
			let [left, right] = &mut want;
			if config.agc {
				gain.process(&mut [&mut left[..n], &mut right[..n]][..count]).unwrap();
			}
			if config.limiter {
				let mut silence = [0.0; 480];
				let other = if count == 1 { &mut silence } else { right };
				for (l, r) in left[..n]
					.chunks_exact_mut(n / 10)
					.zip(other[..n].chunks_exact_mut(n / 10))
				{
					expected.saturated |= api::limit(l, r, &mut limiter.state);
				}
			}
			assert_eq!(actual, expected, "stages {mask}");
			assert!(
				got.as_flattened()
					.iter()
					.zip(want.as_flattened())
					.all(|(a, b)| a.to_bits() == b.to_bits()),
				"stages {mask}"
			);
		}
	}
}
