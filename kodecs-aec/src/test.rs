#![forbid(unsafe_code)]

use super::*;

#[test]
fn auto_traits() {
	fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
	check::<AudioProcessor>();
	check::<BandSplitter>();
	check::<NoiseSuppressor>();
	check::<Agc2>();
	check::<Limiter>();
	check::<Resampler>();
}

fn check_case(line: &str) {
	let mut words = line.split_whitespace();
	let run = match words.next() {
		Some("quantum") => api::quantum,
		Some("echo") => api::echo,
		Some("voice") => api::voice,
		other => panic!("no such case {other:?}"),
	};
	let hex = words.next().unwrap();
	let input: Vec<_> = (0..hex.len())
		.step_by(2)
		.map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
		.collect();
	let expected: u64 = words.next().unwrap().parse().unwrap();
	assert_ne!(expected, 0);
	assert_eq!(run(&input), expected, "{line}");
}

/// Check the case of `input` alone, where Miri has no time for the others.
fn check_frame(input: &str) {
	let mut cases = include_str!("../mir/cases.txt").lines();
	check_case(cases.find(|line| line.starts_with(input)).unwrap());
}

#[test]
fn one_resampled_frame() {
	check_frame("quantum 00 ");
}

#[test]
fn one_echo_frame() {
	check_frame("echo 00 ");
}

#[test]
fn one_voice_frame() {
	check_frame("voice 00 ");
}

fn check_cases() {
	include_str!("../mir/cases.txt").lines().for_each(check_case);
	assert_eq!(
		(whole_call(), long_capture()),
		(4_248_428_738_856_341_446, 9_816_795_458_754_322_507)
	);
}

/// The interpreter's cases are too short for noise to be learned or for speech to be leveled. This capture
/// has both, and every build gives the same bits.
fn long_capture() -> u64 {
	let mut seed = 1_u32;
	let mut random = || {
		seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
		seed as i32 as f32 / 2_147_483_648.0
	};
	let stream = Stream::new(FrameRate::Khz48, Channels::Stereo);
	let mut dsp = AudioProcessor::new(Config::render(stream).capture(stream)).unwrap();
	let mut hash = 0xcbf2_9ce4_8422_2325_u64;
	let mut energies = [0.0_f32; 700];
	for (frame, energy) in energies.iter_mut().enumerate() {
		// Syllables of 200 ms after almost four seconds, over steady noise.
		let speaks = frame >= 390 && frame % 30 < 20;
		let mut planes = [[0.0; 480]; 2];
		for x in planes.as_flattened_mut() {
			*x = 0.005 * random() + if speaks { 0.05 * random() } else { 0.0 };
		}
		let [l, r] = &mut planes;
		dsp.process_capture(&mut [l, r]).unwrap();
		for x in planes.as_flattened() {
			*energy += x * x;
			hash = (hash ^ u64::from(x.to_bits())).wrapping_mul(0x100_0000_01b3);
		}
	}
	// Noise went down by 18 dB of its 8e-3 for each frame, and speech went up from 0.8.
	assert!(
		energies[340..390].iter().all(|x| *x < 3e-4),
		"{:?}",
		&energies[340..390]
	);
	assert!(energies[662..678].iter().all(|x| *x > 2.0), "{:?}", &energies[662..678]);
	hash
}

#[test]
fn matches_interpreter() {
	check_cases();
}

#[test]
fn interpreter_matches_scalar_and_available_avx2_dispatch() {
	assert!(!crate::simd::allow_avx2(false));
	check_cases();
	if crate::simd::allow_avx2(true) {
		check_cases();
	}
	assert!(!crate::simd::allow_avx2(false));
}

#[test]
fn frame_contract() {
	let mut dsp = AudioProcessor::new(
		Config::render(Stream::new(FrameRate::Khz16, Channels::Stereo))
			.capture(Stream::new(FrameRate::Khz16, Channels::Mono)),
	)
	.unwrap();
	let mut mic = [0.25; 160];
	assert_eq!(dsp.process_capture(&mut []), Err(Error::InvalidChannels));
	assert_eq!(
		dsp.process_capture(&mut [&mut mic[..159]]),
		Err(Error::InvalidFrameLength)
	);
	assert_eq!(dsp.process_capture(&mut [&mut mic]).unwrap(), Telemetry::default());
	// Five milliseconds for the canceller, as many for noise suppression, and one for the limiter.
	assert!(mic.iter().all(|x| x.abs() < 1e-6));
	mic.fill(0.25);
	dsp.process_capture(&mut [&mut mic]).unwrap();
	assert!(mic[15].abs() < 1e-6);
	assert!(mic[16] > 0.0);
}

/// The interpreter's cases are too short for a delay to be found. This call has that, adaptation,
/// suppression, near-end speech and a delay that jumps, and every build gives the same bits.
fn whole_call() -> u64 {
	let mut seed = 1_u32;
	let mut random = || {
		seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
		seed as i32 as f32 / 2_147_483_648.0
	};
	let far: Vec<f32> = (0..150 * 480)
		.map(|i| if i / 4800 % 3 < 2 { 0.25 * random() } else { 0.0 })
		.collect();
	let stream = Stream::new(FrameRate::Khz48, Channels::Stereo);
	let mut dsp = AudioProcessor::new(Config::render(stream).capture(stream)).unwrap();
	let mut hash = 0xcbf2_9ce4_8422_2325_u64;
	let mut delays = [0.0; 2];
	// Keep hashing the same analysis samples alongside capture after render became input-only.
	let mut bank = BandSplitter::new(stream.rate);
	for frame in 0..150 {
		let lag = if frame < 90 { 960 } else { 4800 };
		let render = &far[480 * frame..][..480];
		let mut storage = [0.0; 480];
		let split = bank.split(render, &mut storage).unwrap();
		let bands = split.as_slice();
		dsp.process_render(&[render, render]).unwrap();
		let mut planes = [[0.0; 480]; 2];
		for (i, plane) in planes.iter_mut().enumerate() {
			for (at, x) in plane.iter_mut().enumerate() {
				let heard = |back: usize| (480 * frame + at).checked_sub(back).map_or(0.0, |at| far[at]);
				let near = if frame % 50 > 40 { 0.1 * random() } else { 0.0 };
				*x = 0.5 * heard(lag) + 0.125 * heard(lag + 700 + 90 * i) + near + 0.0005 * random();
			}
		}
		let [l, r] = &mut planes;
		delays[frame / 90] = dsp.process_capture(&mut [l, r]).unwrap().delay_ms;
		for x in bands.iter().chain(bands).chain(planes.as_flattened()) {
			hash = (hash ^ u64::from(x.to_bits())).wrapping_mul(0x100_0000_01b3);
		}
	}
	assert!(
		(delays[0] - 20.0).abs() < 1.0 && (delays[1] - 100.0).abs() < 1.0,
		"{delays:?}"
	);
	hash
}
