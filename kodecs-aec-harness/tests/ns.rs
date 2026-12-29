//! Noise suppression over half a minute of each kind of noise, alone and under a talker.
#![forbid(unsafe_code)]

use kodecs_aec::{BandSplitter, Error, FrameRate, NoiseSuppressor};
use kodecs_aec_harness::scene::{
	babble, colored, decibels, fidelity, hum, mix, noise, pink, power, scaled, spectral_distortion, speech,
};
use std::f64::consts::TAU;

const RATE: usize = 16000;
const DELAY: usize = NoiseSuppressor::DELAY;
fn process(s: &mut NoiseSuppressor, bank: &mut BandSplitter, frame: &mut [f32]) -> Result<(), Error> {
	let mut storage = [0.0; 160];
	let mut bands = bank.split(frame, &mut storage)?;
	s.process(&mut bands)?;
	bank.synthesize(&bands, frame)
}

/// The output of a new suppressor, without its delay. It is that much shorter.
fn suppress(input: &[f32]) -> Vec<f32> {
	let mut suppressor = NoiseSuppressor::new();
	let mut bank = BandSplitter::new(FrameRate::Khz16);
	let mut output = input.to_vec();
	for frame in output.as_chunks_mut::<160>().0 {
		process(&mut suppressor, &mut bank, frame).unwrap();
	}
	output.split_off(DELAY)
}

/// How much quieter the output is in part of the signal, in seconds.
fn attenuation(input: &[f32], output: &[f32], from: f64, to: f64) -> f64 {
	let part = (from * RATE as f64) as usize..(to * RATE as f64) as usize;
	decibels(power(&input[part.clone()]), power(&output[part]))
}

fn noises(len: usize) -> [(&'static str, Vec<f32>, f64); 7] {
	// The least attenuation in dB of each noise, over any three seconds. The default takes away up to 18.
	[
		("white", noise(1, len, 0.03), 15.0),
		("air", colored(2, len, 0.5, 0.03), 15.0),
		("ventilation", colored(3, len, 0.9, 0.03), 15.0),
		("fan", colored(4, len, 0.97, 0.03), 14.0),
		("pink", pink(5, RATE, len, 0.03), 15.0),
		("babble", babble(6, RATE, len, 24, 0.03), 14.0),
		("hum", hum(RATE, len, 0.03), 16.0),
	]
}

#[test]
fn steady_noise_stays_suppressed_for_half_a_minute() {
	for (name, input, least) in noises(30 * RATE) {
		let output = suppress(&input);
		let parts: Vec<f64> = (1..9)
			.map(|i| attenuation(&input, &output, 3.0 * f64::from(i), 3.0 * f64::from(i) + 3.0))
			.chain([attenuation(&input, &output, 27.0, 29.9)])
			.collect();
		println!("{name}: {parts:.1?}");
		assert!(parts.iter().all(|part| *part > least), "{name}: {parts:?}");
	}
}

#[test]
fn noise_is_learned_after_silence_a_step_and_a_muted_microphone() {
	let mut input = noise(9, 25 * RATE, 0.01);
	input[..800].fill(0.0);
	for x in &mut input[8 * RATE..] {
		*x *= 4.0;
	}
	input[16 * RATE..19 * RATE].fill(0.0);
	let output = suppress(&input);
	// At first, after 12 dB more, and right after the microphone comes back with the noise it had.
	for (from, to) in [(3.0, 8.0), (11.0, 16.0), (19.0, 20.0), (20.0, 24.9)] {
		let part = attenuation(&input, &output, from, to);
		println!("{from}: {part:.1}");
		assert!(part > 15.0, "{from} s: {part}");
	}
}

/// White noise without its low frequencies.
fn fricative(seed: u64, len: usize, rms: f64) -> Vec<f32> {
	let white = noise(seed, len + 1, 1.0);
	let signal: Vec<f32> = white.windows(2).map(|pair| pair[1] - pair[0]).collect();
	scaled(&signal, rms)
}

#[test]
fn speech_passes_from_its_first_sample() {
	let input = fricative(7, RATE, 0.05);
	let output = suppress(&input);
	for (from, to) in [(0.0, 0.05), (0.05, 0.2), (0.2, 0.5)] {
		let part = attenuation(&input, &output, from, to);
		println!("start {from}: {part:.2}");
		assert!(part < 0.5, "{from} s: {part}");
	}
	let mut input = noise(8, 6 * RATE, 0.001);
	for (x, y) in input[5 * RATE..].iter_mut().zip(fricative(7, RATE / 5, 0.05)) {
		*x += y;
	}
	let output = suppress(&input);
	for (from, to) in [(5.0, 5.02), (5.02, 5.2)] {
		let part = attenuation(&input, &output, from, to);
		println!("onset {from}: {part:.2}");
		assert!(part < 0.5, "{from} s: {part}");
	}
}

#[test]
fn clean_speech_is_kept() {
	for seed in 1..=6 {
		let input = speech(seed, RATE, 20 * RATE, 0.05);
		let output = suppress(&input);
		let input = &input[..output.len()];
		let distortion = spectral_distortion(input, &output, RATE);
		let level = decibels(power(input), power(&output));
		println!("{seed}: {distortion:.2} {level:.2} {:.1}", fidelity(input, &output));
		assert!(distortion < 4.0, "talker {seed}: {distortion} dB");
		assert!(level < 0.5, "talker {seed}: {level} dB");
	}
}

#[test]
fn speech_stands_out_more_from_every_noise() {
	let len = 20 * RATE;
	let half =
		|a: &[f32], b: &[f32], sign: f32| -> Vec<f32> { a.iter().zip(b).map(|(a, b)| 0.5 * (a + sign * b)).collect() };
	for (name, background, _) in noises(len) {
		for snr in [0.0, 5.0, 10.0, 20.0] {
			let (mut gain, mut distortion) = (0.0, 0.0);
			for seed in 1..=3 {
				let clean = speech(seed, RATE, len, 0.05);
				let background = scaled(&background, 0.05 * 10_f64.powf(-snr / 20.0));
				let inverted: Vec<f32> = background.iter().map(|x| -x).collect();
				// Speech and noise take the same gains. With the noise inverted, half the sum of both outputs is
				// the speech in them, and half the difference is the noise (Hagerman and Olofsson, 2004).
				let output = suppress(&mix(&[&clean, &background]));
				let other = suppress(&mix(&[&clean, &inverted]));
				let part = 3 * RATE..output.len();
				let voice = half(&output[part.clone()], &other[part.clone()], 1.0);
				let rest = half(&output[part.clone()], &other[part.clone()], -1.0);
				let after = decibels(power(&voice), power(&rest));
				let before = decibels(power(&clean[part.clone()]), power(&background[part.clone()]));
				gain += (after - before) / 3.0;
				distortion += fidelity(&clean[part], &voice) / 3.0;
			}
			println!("{name} at {snr}: {gain:.1} {distortion:.1}");
			// The noise under loud speech is masked, and stays.
			assert!(
				gain > if snr < 20.0 { 5.0 } else { 2.5 },
				"{name} at {snr} dB: {gain} dB"
			);
			// Speech keeps about as much of itself as noise leaves to be heard.
			let least = match snr {
				0.0 => 2.0,
				5.0 => 5.0,
				10.0 => 9.0,
				_ => 15.0,
			};
			assert!(distortion > least, "{name} at {snr} dB: {distortion} dB");
		}
	}
}

#[test]
fn blocks_join_without_a_step() {
	// The tone is between two bins, whose gains differ.
	let input: Vec<f32> = noise(5, 20 * RATE, 0.02)
		.iter()
		.enumerate()
		.map(|(i, x)| x + 0.05 * (TAU * 250.0 * i as f64 / RATE as f64).sin() as f32)
		.collect();
	let output = suppress(&input);
	let mut steps = [0.0; 80];
	for (i, pair) in output[3 * RATE..].windows(2).enumerate() {
		steps[i % 80] += f64::from(pair[1] - pair[0]).powi(2);
	}
	let mean = steps.iter().sum::<f64>() / 80.0;
	let worst = steps.iter().copied().fold(0.0, f64::max);
	println!("{:.3}", worst / mean);
	assert!(worst < 1.15 * mean, "{}", worst / mean);
}

#[test]
fn what_is_left_of_noise_does_not_tinkle() {
	// The mean square of a bin's power over its squared mean is 2 for noise, and grows with lone tones.
	let input = noise(1, 20 * RATE, 0.03);
	let output = suppress(&input);
	let kurtosis = |signal: &[f32]| {
		let (mut sum, mut squares, mut count) = (0.0, 0.0, 0.0);
		for frame in signal[6 * RATE..].as_chunks::<160>().0 {
			for bin in (10..75).step_by(5) {
				let (mut re, mut im) = (0.0, 0.0);
				for (i, x) in frame.iter().enumerate() {
					let window = 0.5 - 0.5 * (TAU * i as f64 / 160.0).cos();
					let (sin, cos) = (TAU * (bin * i) as f64 / 160.0).sin_cos();
					re += f64::from(*x) * window * cos;
					im += f64::from(*x) * window * sin;
				}
				let power = re * re + im * im;
				sum += power;
				squares += power * power;
				count += 1.0;
			}
		}
		squares * count / (sum * sum)
	};
	let (before, after) = (kurtosis(&input), kurtosis(&output));
	println!("{before:.2} {after:.2}");
	assert!(after < 1.25 * before, "{before} {after}");
}

#[test]
fn no_aggressiveness_is_only_a_delay() {
	let input = mix(&[&speech(3, RATE, 5 * RATE, 0.1), &noise(3, 5 * RATE, 0.02)]);
	let mut suppressor = NoiseSuppressor::with_aggressiveness(0.0).unwrap();
	let mut bank = BandSplitter::new(FrameRate::Khz16);
	let mut output = input.clone();
	for (i, frame) in output.as_chunks_mut::<160>().0.iter_mut().enumerate() {
		// It goes on learning, so that noise suppression starts at once.
		suppressor.set_aggressiveness(if i < 400 { 0.0 } else { 1.0 }).unwrap();
		process(&mut suppressor, &mut bank, frame).unwrap();
	}
	assert!(output[..DELAY].iter().all(|x| x.abs() < 1.0 / 32768.0));
	for (x, y) in input.iter().zip(&output[DELAY..64000]) {
		assert!((x - y).abs() < 1.0 / 32768.0, "{x} {y}");
	}
	assert!(fidelity(&input[64000..79000], &output[64000 + DELAY..79000 + DELAY]) < 15.0);
}

#[test]
fn invalid_input_changes_nothing() {
	let background = noise(2, 160 * 50, 0.03);
	for (bad, error) in [
		(f32::NAN, Error::NonFinite),
		(f32::INFINITY, Error::NonFinite),
		(-65537.0, Error::OutOfRange),
	] {
		let (mut suppressor, mut control) = (NoiseSuppressor::new(), NoiseSuppressor::new());
		let (mut bank, mut control_bank) = (BandSplitter::new(FrameRate::Khz16), BandSplitter::new(FrameRate::Khz16));
		for frame in background.as_chunks::<160>().0 {
			let mut broken = *frame;
			broken[159] = bad;
			assert_eq!(process(&mut suppressor, &mut bank, &mut broken), Err(error));
			assert_eq!(broken[..159], frame[..159]);
			let (mut a, mut b) = (*frame, *frame);
			process(&mut suppressor, &mut bank, &mut a).unwrap();
			process(&mut control, &mut control_bank, &mut b).unwrap();
			assert_eq!(a, b);
		}
	}
	let mut suppressor = NoiseSuppressor::new();
	let mut bank = BandSplitter::new(FrameRate::Khz16);
	assert_eq!(
		process(&mut suppressor, &mut bank, &mut [0.0; 161]),
		Err(Error::InvalidFrameLength)
	);
	assert_eq!(suppressor.set_aggressiveness(f32::NAN), Err(Error::NonFinite));
	assert_eq!(suppressor.set_aggressiveness(1.1), Err(Error::OutOfRange));
	assert!(NoiseSuppressor::with_aggressiveness(-0.1).is_err());
	assert_eq!(suppressor.aggressiveness(), 0.75);
}
