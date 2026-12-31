//! Synthetic calls for the tests, and inputs shared by the stable regression replay and libFuzzer.
#![forbid(unsafe_code)]

pub mod scene;

use kodecs_aec::{
	Agc2, AudioProcessor, BandSplitter, Channels, Config, Error, FrameRate, Limiter, NoiseSuppressor, Resampler, Stream,
};

fn samples(data: &[u8]) -> (FrameRate, [f32; 480]) {
	let rate = match data.first().copied().unwrap_or(0) % 3 {
		0 => FrameRate::Khz16,
		1 => FrameRate::Khz32,
		_ => FrameRate::Khz48,
	};
	let mut input = [0.0; 480];
	for (x, bytes) in input
		.iter_mut()
		.zip(data.get(1..).unwrap_or_default().as_chunks::<4>().0.iter().cycle())
	{
		*x = f32::from_le_bytes(*bytes);
	}
	(rate, input)
}

/// Exercise both low-band resampling and complete reconstruction.
pub fn aec_resample(data: &[u8]) {
	let (rate, input) = samples(data);
	let n = rate.frame_samples();
	let input = &input[..n];
	let mut bank = BandSplitter::new(rate);
	let mut bands = [0.0; 480];
	let mut output = [0.0; 480];
	let typed = bank.split(input, &mut bands[..n]);
	if let Some(sample) = input.iter().find(|x| !x.is_finite() || x.abs() > f32::MAX / 2048.0) {
		assert_eq!(
			typed.unwrap_err(),
			if sample.is_finite() {
				Error::OutOfRange
			} else {
				Error::NonFinite
			}
		);
		return;
	}
	let typed = typed.unwrap();
	assert!(typed.as_slice().iter().all(|x| x.is_finite()));
	let mut low = [0.0; 160];
	let mut down = Resampler::downsample(rate);
	let mut upsampler = Resampler::upsample(rate);
	down.process(input, &mut low).unwrap();
	assert_eq!(low, typed.as_slice()[..160]);
	// A finite near-MAX input may produce bands outside the public input range.
	if typed.as_slice().iter().all(|x| x.abs() <= f32::MAX / 2048.0) {
		bank.synthesize(&typed, &mut output[..n]).unwrap();
		assert!(output.iter().all(|x| x.is_finite()));
		upsampler.process(&low, &mut output[..n]).unwrap();
		assert!(output.iter().all(|x| x.is_finite()));
	}
}

/// Exercise linked stereo limiting, including the lookahead tail.
pub fn aec_limiter(data: &[u8]) {
	let (rate, mut left) = samples(data);
	let mut right = left;
	right[..rate.frame_samples()].reverse();
	let mut limiter = Limiter::new(rate, Channels::Stereo);
	let left = &mut left[..rate.frame_samples()];
	let right = &mut right[..rate.frame_samples()];
	let finite = left.iter().all(|x| x.is_finite());
	let crossed = left.iter().any(|x| x.abs() > 0.9);
	let result = limiter.process(&mut [left, right]);
	if !finite {
		assert_eq!(result, Err(Error::NonFinite));
		return;
	}
	assert_eq!(result, Ok(crossed));
	assert!(left.iter().chain(right.iter()).all(|x| x.abs() < 1.0));
	left.fill(0.0);
	right.fill(0.0);
	assert_eq!(limiter.process(&mut [left, right]), Ok(false));
	assert!(left.iter().chain(right.iter()).all(|x| x.abs() < 1.0));
}

/// A level for a setter that takes zero to one, and what the setter has to say to it.
fn level(pick: u8) -> (f32, Result<(), Error>) {
	match pick % 8 {
		0 => (0.0, Ok(())),
		1 => (1.0, Ok(())),
		2 => (0.5, Ok(())),
		3 => (f32::NAN, Err(Error::NonFinite)),
		4 => (f32::INFINITY, Err(Error::NonFinite)),
		5 => (-f32::MIN_POSITIVE, Err(Error::OutOfRange)),
		6 => (1.0 + f32::EPSILON, Err(Error::OutOfRange)),
		_ => (f32::MAX, Err(Error::OutOfRange)),
	}
}

/// Call with planes that don't fit this stream. Each has to be refused with all samples and telemetry as they were.
fn misfit(dsp: &mut AudioProcessor, render: Stream, capture: Stream, pick: u8) {
	let shape = |stream: Stream| -> (Vec<usize>, Error) {
		let (n, count) = (stream.rate.frame_samples(), stream.channels.count());
		let mut lengths = vec![n; count];
		let error = match pick % 6 {
			0 => {
				lengths.clear();
				Error::InvalidChannels
			}
			1 => {
				lengths = vec![n; 3 - count];
				Error::InvalidChannels
			}
			2 => {
				lengths = vec![n; 3];
				Error::InvalidChannels
			}
			// Only the last plane, so that those of stereo differ.
			wrong => {
				lengths[count - 1] = [n - 1, n + 1, 0][usize::from(wrong) - 3];
				Error::InvalidFrameLength
			}
		};
		(lengths, error)
	};
	let last = dsp.telemetry();
	let (lengths, error) = shape(render);
	let planes: Vec<Vec<f32>> = lengths.iter().map(|&n| vec![0.25; n]).collect();
	let planes: Vec<&[f32]> = planes.iter().map(Vec::as_slice).collect();
	assert_eq!(dsp.process_render(&planes), Err(error));
	let (lengths, error) = shape(capture);
	let mut planes: Vec<Vec<f32>> = lengths.iter().map(|&n| vec![0.25; n]).collect();
	let mut slices: Vec<&mut [f32]> = planes.iter_mut().map(Vec::as_mut_slice).collect();
	assert_eq!(dsp.process_capture(&mut slices), Err(error));
	assert!(planes.iter().flatten().all(|x| *x == 0.25));
	assert_eq!(dsp.telemetry(), last);
}

/// Run a short call. The first byte picks both formats, and the second the channels by its low two bits and
/// the stages to leave out by the next five. Then each frame takes one byte for how its calls come, what is
/// in them, and whether a setter or a call with the wrong planes comes first, as the byte after it says.
/// Raw samples are from the bytes after it too.
pub fn aec_cancel(data: &[u8]) {
	let [formats, layout, frames @ ..] = data else { return };
	let rates = [FrameRate::Khz16, FrameRate::Khz32, FrameRate::Khz48];
	let channels = [Channels::Mono, Channels::Stereo];
	let render = Stream::new(rates[usize::from(formats % 3)], channels[usize::from(layout & 1)]);
	let capture = Stream::new(
		rates[usize::from(formats / 3 % 3)],
		channels[usize::from(layout >> 1 & 1)],
	);
	let mut config = Config::render(render).capture(capture);
	config.high_pass = layout & 4 == 0;
	config.echo_cancellation = layout & 8 == 0;
	config.noise_suppression = layout & 16 == 0;
	config.agc = layout & 32 == 0;
	config.limiter = layout & 64 == 0;
	let mut dsp = AudioProcessor::new(config).unwrap();
	let mut seed = 1_u32;
	// Long enough for a delay to be found, and bounded by the input.
	for (at, &byte) in frames.iter().enumerate().take(200) {
		let raw = &frames[at..];
		let pick = raw.get(1).copied().unwrap_or(0);
		match byte >> 6 {
			0 => {}
			1 => {
				let (level, expected) = level(pick);
				assert_eq!(dsp.set_noise_suppression_aggressiveness(level), expected);
			}
			2 => {
				let (level, expected) = level(pick);
				assert_eq!(dsp.set_agc_target_level(level), expected);
			}
			_ => misfit(&mut dsp, render, capture, pick),
		}
		let mut plane = |stream: Stream, echo: f32| -> Vec<f32> {
			(0..stream.rate.frame_samples())
				.map(|i| {
					seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
					let noise = echo * (seed as i32 as f32 / i32::MAX as f32);
					match byte >> 3 & 7 {
						0 => raw
							.get(4 * i..4 * i + 4)
							.map_or(0.0, |x| f32::from_le_bytes(x.try_into().unwrap())),
						1 => 0.0,
						2 => 65536.0 * noise.signum(),
						3 => 1e-30 * noise,
						4 => 1.5 * noise,
						_ => 0.1 * noise,
					}
				})
				.collect()
		};
		let valid = |planes: &[Vec<f32>]| planes.iter().flatten().all(|x| x.abs() <= 65536.0);
		// None, one, or a burst of up to six.
		for _ in 0..byte & 7 {
			let input: Vec<_> = (0..render.channels.count()).map(|_| plane(render, 1.0)).collect();
			let planes: Vec<&[f32]> = input.iter().map(Vec::as_slice).collect();
			assert_eq!(dsp.process_render(&planes).is_ok(), valid(&input));
			if byte & 7 == 7 {
				break;
			}
		}
		let mut output: Vec<_> = (0..capture.channels.count()).map(|_| plane(capture, 0.5)).collect();
		let before = output.clone();
		let last = dsp.telemetry();
		let result = dsp.process_capture(&mut output.iter_mut().map(Vec::as_mut_slice).collect::<Vec<_>>());
		if let Ok(telemetry) = result {
			assert!(valid(&before));
			assert!(output.iter().flatten().all(|x| x.is_finite()));
			if config.limiter {
				assert!(output.iter().flatten().all(|x| x.abs() < 1.0));
			} else {
				assert!(!telemetry.saturated);
			}
			for number in [telemetry.erle_db, telemetry.delay_ms, telemetry.echo_return_loss_db] {
				assert!(number.is_finite(), "{telemetry:?}");
			}
			assert!((0.0..=500.0).contains(&telemetry.delay_ms), "{telemetry:?}");
		} else {
			assert!(!valid(&before));
			assert_eq!(dsp.telemetry(), last);
			for (a, b) in output.iter().flatten().zip(before.iter().flatten()) {
				assert_eq!(a.to_bits(), b.to_bits());
			}
		}
	}
}

/// Run noise suppression and AGC2 over a second. After the rate and one frame of raw samples, each byte
/// scales that frame once, so that levels, speech and silence alternate. Its low two bits also set the
/// aggressiveness or the target first, or call AGC2 with planes that don't fit each other.
pub fn aec_ns_agc2(data: &[u8]) {
	let (rate, input) = samples(data);
	let n = rate.frame_samples();
	let input = &input[..n];
	let mut suppressor = NoiseSuppressor::new();
	let mut agc = Agc2::new();
	let mut left = input.to_vec();
	let result = agc.process(&mut [&mut left]);
	if let Some(sample) = input.iter().find(|x| !x.is_finite() || x.abs() > 65536.0) {
		let error = if sample.is_finite() {
			Error::OutOfRange
		} else {
			Error::NonFinite
		};
		assert_eq!(result, Err(error));
		assert!(left.iter().zip(input).all(|(a, b)| a.to_bits() == b.to_bits()));
		return;
	}
	result.unwrap();

	let mut bank = BandSplitter::new(rate);
	let mut storage = vec![0.0; n];
	let mut right = vec![0.0; n];
	// A fuzzer starts with short inputs, whose samples repeat. There the same bytes are scales too.
	let scales = data.get(1 + 4 * n..).filter(|scales| !scales.is_empty());
	let scales = scales.or(data.get(1..)).unwrap_or_default();
	for i in 0..100 {
		let byte = scales.get(i % scales.len().max(1)).copied().unwrap_or(252);
		let scale = f32::from(byte) / 252.0;
		let (level, expected) = level(byte >> 2);
		match byte & 3 {
			0 => {}
			1 => {
				let last = suppressor.aggressiveness();
				assert_eq!(suppressor.set_aggressiveness(level), expected);
				assert_eq!(suppressor.aggressiveness(), if expected.is_ok() { level } else { last });
			}
			2 => {
				let last = agc.target_level();
				assert_eq!(agc.set_target_level(level), expected);
				assert_eq!(agc.target_level(), if expected.is_ok() { level } else { last });
			}
			_ => {
				let (mut a, mut b) = ([0.25; 480], [0.25; 480]);
				// Also a length that another rate has.
				let other = [0, n - 1, if n == 160 { 320 } else { 160 }][usize::from(byte >> 2) % 3];
				let result = agc.process(&mut [&mut a[..n], &mut b[..other]]);
				assert_eq!(result, Err(Error::InvalidFrameLength));
				let result = agc.process(&mut [&mut a[..other], &mut b[..n]]);
				assert_eq!(result, Err(Error::InvalidFrameLength));
				assert!(a.iter().chain(&b).all(|x| *x == 0.25));
			}
		}
		for (x, z) in left.iter_mut().zip(input) {
			*x = (z * scale).clamp(-65536.0, 65536.0);
		}
		let mut bands = bank.split(&left, &mut storage).unwrap();
		// Analysis can amplify a valid full-rate sample past the suppressor's input limit.
		if bands.as_slice().iter().any(|x| x.abs() > 65536.0) {
			let before = bands.as_slice().to_vec();
			assert_eq!(suppressor.process(&mut bands), Err(Error::OutOfRange));
			assert_eq!(bands.as_slice(), before);
			continue;
		}
		suppressor.process(&mut bands).unwrap();
		assert!(bands.as_slice().iter().all(|x| x.abs() <= 4.0 * 65536.0));
		bank.synthesize(&bands, &mut right).unwrap();
		for x in &mut right {
			*x = x.clamp(-65536.0, 65536.0);
		}
		agc.process(&mut [&mut left, &mut right]).unwrap();
		assert!(left.iter().chain(&right).all(|x| x.abs() <= 4.001 * 65536.0));
	}
}
