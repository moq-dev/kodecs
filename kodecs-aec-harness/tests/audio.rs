//! Measure the whole public path, including state across 10 ms boundaries.
#![forbid(unsafe_code)]
use kodecs_aec::{
	Agc2, AudioProcessor, BandSplitter, Channels, Config, Error, FrameRate, Limiter, NoiseSuppressor, Resampler, Stream,
};
use std::f64::consts::TAU;

const RATES: [FrameRate; 3] = [FrameRate::Khz16, FrameRate::Khz32, FrameRate::Khz48];

fn tone(n: usize, hz: usize, amplitude: f32) -> Vec<f32> {
	(0..n)
		.map(|i| amplitude * (TAU * (hz * i) as f64 / (100 * n) as f64).cos() as f32)
		.collect()
}

fn amplitude(samples: &[f32]) -> f64 {
	(2.0 * samples.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>() / samples.len() as f64).sqrt()
}

#[test]
fn subband_selectivity_and_resampling() {
	for rate in &RATES[1..] {
		let n = rate.frame_samples();
		for hz in (100..n * 50).step_by(300) {
			// The prototype leaves a 1 kHz transition either side of each crossover.
			if hz.abs_diff(8000) < 1000 || hz.abs_diff(16000) < 1000 {
				continue;
			}
			let input = tone(n, hz, 1.0);
			let mut bank = BandSplitter::new(*rate);
			let mut down = Resampler::downsample(*rate);
			let mut upsampler = Resampler::upsample(*rate);
			let mut bands = vec![0.0; n];
			let mut low = [0.0; 160];
			let mut up = vec![0.0; n];
			// Analysis and synthesis each need less than one frame of history.
			for _ in 0..3 {
				let typed = bank.split(&input, &mut bands).unwrap();
				down.process(&input, &mut low).unwrap();
				assert_eq!(low, typed.as_slice()[..160]);
				upsampler.process(&low, &mut up).unwrap();
			}
			for (k, band) in bands.as_chunks::<160>().0.iter().enumerate() {
				let target = f64::from(k == hz / 8000);
				let a = amplitude(band);
				assert!((a - target).abs() < 0.001, "{rate:?} {hz} Hz band {k} amplitude {a}");
			}
			let a = amplitude(&up);
			assert!(
				(a - f64::from(hz < 8000)).abs() < 0.001,
				"{rate:?} {hz} Hz round trip {a}"
			);
		}
	}
}

#[test]
fn reconstructs_all_phases_across_frames() {
	let mut seed = 123_u32;
	for rate in RATES {
		let n = rate.frame_samples();
		let mut signal = vec![0.0; 5 * n];
		for x in &mut signal[..4 * n] {
			seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
			*x = (seed as i32 as f32) / (i32::MAX as f32);
		}
		let mut bank = BandSplitter::new(rate);
		let mut bands = vec![0.0; n];
		let mut output = vec![0.0; 5 * n];
		for (input, out) in signal.chunks_exact(n).zip(output.chunks_exact_mut(n)) {
			let bands = bank.split(input, &mut bands).unwrap();
			bank.synthesize(&bands, out).unwrap();
		}
		// Below one 16-bit PCM step, including the leading silence and drain.
		for (i, &x) in output.iter().enumerate() {
			let expected = i.checked_sub(rate.bank_delay()).map_or(0.0, |j| signal[j]);
			assert!(
				(x - expected).abs() < 1.0 / 32768.0,
				"{rate:?} sample {i} got {x} expected {expected}"
			);
		}
	}
}

#[test]
fn capture_blocks_dc_and_rumble_but_render_preserves_dc() {
	for rate in RATES {
		let n = rate.frame_samples();
		let mut dsp = AudioProcessor::new(
			Config::render(Stream::new(rate, Channels::Mono)).capture(Stream::new(rate, Channels::Mono)),
		)
		.unwrap();
		let dc = vec![0.5; n];
		let mut mic = dc.clone();
		let mut bank = BandSplitter::new(rate);
		let mut reference = vec![0.0; n];
		for _ in 0..8 {
			dsp.process_render(&[&dc]).unwrap();
			bank.split(&dc, &mut reference).unwrap();
			mic.copy_from_slice(&dc);
			dsp.process_capture(&mut [&mut mic]).unwrap();
		}
		assert!(reference[..160].iter().all(|x| (*x - 0.5).abs() < 0.001));
		assert!(mic.iter().all(|x| x.abs() < 1.0 / 32768.0));
		// Without render, so that nothing is suppressed, and with noise suppression and AGC2 off.
		let mut dsp = AudioProcessor::new(
			Config::render(Stream::new(rate, Channels::Mono)).capture(Stream::new(rate, Channels::Mono)),
		)
		.unwrap();
		dsp.set_noise_suppression_aggressiveness(0.0).unwrap();
		dsp.set_agc_target_level(0.0).unwrap();
		for hz in [10, 1000] {
			let mut out = Vec::new();
			for frame in 0..20 {
				for (i, x) in mic.iter_mut().enumerate() {
					*x = 0.5 * (TAU * (hz * (i + frame * n)) as f64 / (100 * n) as f64).cos() as f32;
				}
				dsp.process_capture(&mut [&mut mic]).unwrap();
				if frame >= 10 {
					out.extend_from_slice(&mic);
				}
			}
			// Two 60 Hz poles predict 0.027 at 10 Hz and 0.996 at 1 kHz.
			let gain = amplitude(&out) / 0.5;
			assert!(
				(gain - if hz == 10 { 0.027 } else { 0.996 }).abs() < 0.002,
				"{rate:?} {hz} Hz gain {gain}"
			);
		}
	}
}

#[test]
fn limiter_anticipates_a_peak_in_the_next_frame_and_links_stereo() {
	for rate in RATES {
		let n = rate.frame_samples();
		let delay = n / 10;
		let mut limiter = Limiter::new(rate, Channels::Stereo);
		let mut left = vec![0.5; n];
		let mut right = vec![-0.25; n];
		assert!(!limiter.process(&mut [&mut left, &mut right]).unwrap());
		assert!(left[..delay].iter().all(|x| *x == 0.0));
		assert!(left[delay..].iter().all(|x| *x == 0.5));
		left.fill(0.5);
		right.fill(-0.25);
		right[0] = -4.0;
		assert!(limiter.process(&mut [&mut left, &mut right]).unwrap());
		assert!(left[..delay].windows(2).all(|pair| pair[0] > pair[1]));
		assert!(right[delay] > -1.0 && right[delay] < -0.90);
		assert_eq!(left[delay] * -8.0, right[delay]);
		assert!(left[n - 1] > left[delay] && left[n - 1] < 0.5);
	}
}

#[test]
fn overload_is_smooth_and_does_not_flatten_sine_peaks() {
	for rate in RATES {
		let n = rate.frame_samples();
		let mut limiter = Limiter::new(rate, Channels::Mono);
		let input = tone(n, 1000, 2.0);
		let mut plane = input.clone();
		limiter.process(&mut [&mut plane]).unwrap();
		plane.copy_from_slice(&input);
		assert!(limiter.process(&mut [&mut plane]).unwrap());
		let gain = plane[0] / input[0];
		assert!(plane[0] > 0.90 && plane[0] < 1.0);
		// 1 kHz repeats once in each lookahead block. Uniform gain preserves its shape.
		for (x, y) in input.iter().zip(plane) {
			assert!((y - x * gain).abs() < f32::EPSILON);
		}
	}
}

#[test]
fn invalid_second_plane_is_transactional() {
	for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX] {
		let rate = FrameRate::Khz48;
		let mut dsp = AudioProcessor::new(
			Config::render(Stream::new(rate, Channels::Stereo)).capture(Stream::new(rate, Channels::Stereo)),
		)
		.unwrap();
		let mut a = [0.4; 480];
		let mut b = [3.0; 480];
		// The overload is louder in the second frame, as the first starts with the latency.
		dsp.process_capture(&mut [&mut a, &mut b]).unwrap();
		(a, b) = ([0.4; 480], [3.0; 480]);
		assert!(dsp.process_capture(&mut [&mut a, &mut b]).unwrap().saturated);
		let mut control = dsp.clone();
		let last = dsp.telemetry();
		let first = a;
		b[479] = bad;
		let err = if bad.is_finite() {
			Error::OutOfRange
		} else {
			Error::NonFinite
		};
		assert_eq!(dsp.process_capture(&mut [&mut a, &mut b]), Err(err));
		assert_eq!(dsp.telemetry(), last);
		assert_eq!(a, first);
		assert_eq!(dsp.process_render(&[&a, &b]), Err(err));
		b.fill(0.25);
		let (mut c, mut d) = (a, b);
		dsp.process_render(&[&a, &b]).unwrap();
		control.process_render(&[&a, &b]).unwrap();
		dsp.process_capture(&mut [&mut a, &mut b]).unwrap();
		control.process_capture(&mut [&mut c, &mut d]).unwrap();
		assert_eq!((a, b), (c, d));
	}
}

#[test]
fn directions_keep_their_own_rate_and_layout() {
	for render in RATES {
		for capture in RATES {
			let mut dsp = AudioProcessor::new(
				Config::render(Stream::new(render, Channels::Stereo)).capture(Stream::new(capture, Channels::Mono)),
			)
			.unwrap();
			// What the banks give alone. The canceller only hears the low bands, so it does the same with
			// render that is at 16 kHz to begin with.
			let mut banks = [BandSplitter::new(render), BandSplitter::new(render)];
			let low = Stream::new(FrameRate::Khz16, Channels::Stereo);
			let mut alone =
				AudioProcessor::new(Config::render(low).capture(Stream::new(capture, Channels::Mono))).unwrap();
			let (n, m) = (render.frame_samples(), capture.frame_samples());
			let left = tone(n, 1000, 0.5);
			let right = tone(n, 3000, 0.25);
			for _ in 0..3 {
				let (mut a, mut b) = (vec![0.0; n], vec![0.0; n]);
				dsp.process_render(&[&left, &right]).unwrap();
				banks[0].split(&left, &mut a).unwrap();
				banks[1].split(&right, &mut b).unwrap();
				alone.process_render(&[&a[..160], &b[..160]]).unwrap();
				let mut mic = tone(m, 2000, 0.5);
				let mut expected = mic.clone();
				let telemetry = dsp.process_capture(&mut [&mut mic]).unwrap();
				assert_eq!(telemetry, alone.process_capture(&mut [&mut expected]).unwrap());
				assert_eq!(mic, expected, "render {render:?} capture {capture:?}");
			}
			// The 1 kHz reference lands in the low band, which is at 16 kHz whatever the rate.
			let mut bands = vec![0.0; n];
			banks[0].split(&left, &mut bands).unwrap();
			assert!((amplitude(&bands[..160]) - 0.5).abs() < 0.001);
			if n != m {
				assert_eq!(
					dsp.process_render(&[&vec![0.0; m], &vec![0.0; m]]),
					Err(Error::InvalidFrameLength)
				);
				assert_eq!(
					dsp.process_capture(&mut [&mut vec![0.0; n]]),
					Err(Error::InvalidFrameLength)
				);
			}
		}
	}
}

#[test]
fn capture_latency_is_the_bank_both_suppressors_and_the_lookahead() {
	// Samples at each rate, so 11 ms at 16 kHz and 14.94 ms at 32 and 48 kHz.
	for (rate, expected) in RATES.into_iter().zip([176, 478, 717]) {
		let n = rate.frame_samples();
		let stream = Stream::new(rate, Channels::Mono);
		let mut dsp = AudioProcessor::new(Config::render(stream).capture(stream)).unwrap();
		let mut mic = vec![0.0; 2 * n];
		mic[0] = 0.5;
		for frame in mic.chunks_exact_mut(n) {
			dsp.process_capture(&mut [frame]).unwrap();
		}
		let peak = (0..2 * n)
			.max_by(|&a, &b| mic[a].abs().total_cmp(&mic[b].abs()))
			.unwrap();
		assert_eq!(peak, expected, "{rate:?}");
		let canceller = n / 2;
		assert_eq!(
			rate.bank_delay() + canceller + NoiseSuppressor::DELAY * n / 160 + n / 10,
			expected
		);
	}
}

#[test]
fn channel_counts_are_checked_at_conversion() {
	for count in [0, 3, usize::MAX] {
		let err = Channels::try_from(count).unwrap_err();
		assert_eq!(err, Error::InvalidChannels);
		assert!(err.to_string().contains("one or two"));
	}
	for (count, channels) in [(1, Channels::Mono), (2, Channels::Stereo)] {
		assert_eq!(channels.count(), count);
		assert_eq!(Channels::try_from(count), Ok(channels));
	}
}

#[test]
fn stage_selection_and_live_levels_have_distinct_delays() {
	let stream = Stream::new(FrameRate::Khz16, Channels::Mono);
	let mut config = Config::render(stream).capture(stream);
	config.high_pass = false;
	config.echo_cancellation = false;
	config.agc = false;
	config.limiter = false;
	config.noise_suppression_aggressiveness = 0.0;
	let mut delayed = AudioProcessor::new(config).unwrap();
	config.noise_suppression = false;
	let mut bypassed = AudioProcessor::new(config).unwrap();
	let mut input = [0.0; 160];
	input[0] = 1.5;
	let mut mic = input;
	bypassed.process_capture(&mut [&mut mic]).unwrap();
	assert_eq!(mic, input);
	for strength in [0.0, 1.0, 0.0] {
		delayed.set_noise_suppression_aggressiveness(strength).unwrap();
		mic = input;
		delayed.process_capture(&mut [&mut mic]).unwrap();
		let peak = (0..mic.len())
			.max_by(|&a, &b| mic[a].abs().total_cmp(&mic[b].abs()))
			.unwrap();
		assert_eq!(peak, NoiseSuppressor::DELAY);
	}
}

#[test]
fn synthesis_checks_the_source_rate_before_writing() {
	let mut bank = BandSplitter::new(FrameRate::Khz48);
	let mut storage = [0.0; 480];
	let bands = bank.split(&[0.5; 480], &mut storage).unwrap();
	let mut other = BandSplitter::new(FrameRate::Khz16);
	let mut output = [1.0; 160];
	assert_eq!(other.synthesize(&bands, &mut output), Err(Error::InvalidFrameLength));
	assert_eq!(output, [1.0; 160]);
}

/// Signed noise that repeats for a seed.
fn noise(seed: &mut u32, size: f32) -> f32 {
	*seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
	size * (*seed as i32 as f32 / i32::MAX as f32)
}

#[test]
fn bypassed_stages_pass_capture_bit_for_bit_at_every_rate() {
	for rate in RATES {
		let n = rate.frame_samples();
		let stream = Stream::new(rate, Channels::Stereo);
		let mut config = Config::render(stream).capture(stream);
		config.high_pass = false;
		config.echo_cancellation = false;
		config.noise_suppression = false;
		config.agc = false;
		config.limiter = false;
		let mut bypassed = AudioProcessor::new(config).unwrap();
		config.limiter = true;
		let mut limited = AudioProcessor::new(config).unwrap();
		let mut seed = 5;
		let mut late = vec![0.0; n / 10];
		for _ in 0..4 {
			let input: Vec<f32> = (0..n).map(|_| noise(&mut seed, 0.5)).collect();
			let (mut left, mut right) = (input.clone(), input.clone());
			bypassed.process_render(&[&input, &input]).unwrap();
			bypassed.process_capture(&mut [&mut left, &mut right]).unwrap();
			assert_eq!((&left, &right), (&input, &input), "{rate:?}");
			// Only the lookahead of the limiter is left.
			limited.process_capture(&mut [&mut left, &mut right]).unwrap();
			late.extend(&input);
			assert_eq!(left, late[..n], "{rate:?}");
			late.drain(..n);
			// Render is still checked.
			let bad = vec![f32::NAN; n];
			assert_eq!(bypassed.process_render(&[&input, &bad]), Err(Error::NonFinite));
		}
	}
}

/// After a call, a reset processor does what a new one with the same levels does, in every bit.
#[test]
fn a_reset_processor_acts_as_a_new_one() {
	for (rate, stages) in RATES.into_iter().flat_map(|rate| [(rate, 0), (rate, 1), (rate, 2)]) {
		let n = rate.frame_samples();
		let stream = Stream::new(rate, Channels::Stereo);
		let mut config = Config::render(stream).capture(stream);
		config.echo_cancellation = stages != 1;
		config.noise_suppression = stages != 2;
		let mut used = AudioProcessor::new(config).unwrap();
		used.set_noise_suppression_aggressiveness(0.5).unwrap();
		used.set_agc_target_level(0.25).unwrap();
		config.noise_suppression_aggressiveness = 0.5;
		config.agc_target_level = 0.25;
		let mut new = AudioProcessor::new(config).unwrap();

		// Echo comes a frame late, and is found within a second.
		let call = |dsp: &mut AudioProcessor, mut seed: u32| {
			let mut last = vec![0.0; n];
			let mut bits = Vec::new();
			for _ in 0..100 {
				let render: Vec<f32> = (0..n).map(|_| noise(&mut seed, 0.3)).collect();
				let mut left: Vec<f32> = last.iter().map(|x| 0.5 * x + noise(&mut seed, 0.001)).collect();
				let mut right = left.clone();
				dsp.process_render(&[&render, &render]).unwrap();
				dsp.process_capture(&mut [&mut left, &mut right]).unwrap();
				bits.extend(left.iter().chain(&right).map(|x| x.to_bits()));
				last = render;
			}
			(bits, dsp.telemetry())
		};
		let (_, learned) = call(&mut used, 7);
		assert_eq!(learned.delay_ms > 5.0, config.echo_cancellation, "{rate:?} {learned:?}");
		used.reset();
		assert_eq!(used.telemetry(), new.telemetry());
		assert!(call(&mut used, 9) == call(&mut new, 9), "{rate:?} {stages}");
	}
}

#[test]
fn reset_components_act_as_new_ones() {
	let mut seed = 3;
	let frames: Vec<[f32; 480]> = (0..50)
		.map(|_| std::array::from_fn(|_| noise(&mut seed, 0.95)))
		.collect();
	let mut bank = BandSplitter::new(FrameRate::Khz48);
	let mut suppressor = NoiseSuppressor::with_aggressiveness(0.5).unwrap();
	let mut agc = Agc2::with_target_level(0.25).unwrap();
	let mut limiter = Limiter::new(FrameRate::Khz48, Channels::Mono);
	let mut down = Resampler::downsample(FrameRate::Khz48);
	let mut up = Resampler::upsample(FrameRate::Khz48);
	let mut call = || {
		let mut outputs = Vec::new();
		for frame in &frames {
			let (mut storage, mut output, mut low) = ([0.0; 480], [0.0; 480], [0.0; 160]);
			let mut bands = bank.split(frame, &mut storage).unwrap();
			suppressor.process(&mut bands).unwrap();
			bank.synthesize(&bands, &mut output).unwrap();
			agc.process(&mut [&mut output]).unwrap();
			limiter.process(&mut [&mut output]).unwrap();
			outputs.extend(output.map(f32::to_bits));
			down.process(frame, &mut low).unwrap();
			up.process(&low, &mut output).unwrap();
			outputs.extend(output.map(f32::to_bits));
		}
		bank.reset();
		suppressor.reset();
		agc.reset();
		limiter.reset();
		down.reset();
		up.reset();
		outputs
	};
	assert!(call() == call());
	assert_eq!((suppressor.aggressiveness(), agc.target_level()), (0.5, 0.25));
}

/// Upper bands that a lower rate left out for a while would otherwise go on with what they had.
#[test]
fn a_noise_suppressor_starts_over_at_another_rate() {
	let mut seed = 3;
	let mut reused = NoiseSuppressor::new();
	for rate in [FrameRate::Khz48, FrameRate::Khz16, FrameRate::Khz48, FrameRate::Khz32] {
		let n = rate.frame_samples();
		let mut new = NoiseSuppressor::new();
		let mut bank = BandSplitter::new(rate);
		for frame in 0..50 {
			let input: Vec<f32> = (0..n).map(|_| noise(&mut seed, 0.2)).collect();
			let mut again = bank.clone();
			let (mut output, mut expected) = (vec![0.0; n], vec![0.0; n]);
			reused.process(&mut bank.split(&input, &mut output).unwrap()).unwrap();
			new.process(&mut again.split(&input, &mut expected).unwrap()).unwrap();
			assert!(output == expected, "{rate:?} frame {frame}");
		}
	}
}
