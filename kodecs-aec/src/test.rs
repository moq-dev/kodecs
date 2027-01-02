#![forbid(unsafe_code)]

use super::*;

mod calls;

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
	calls::check();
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

#[test]
fn one_echo_frame_runs_the_complete_capture_pipeline() {
	let stream = Stream::new(FrameRate::Khz16, Channels::Mono);
	let mut processor = AudioProcessor::new(Config::render(stream).capture(stream)).unwrap();
	let mut capture = [0.0; 160];
	processor.process_render(&[&capture]).unwrap();
	let meters = processor.process_capture(&mut [&mut capture]).unwrap();
	assert_eq!(capture, [0.0; 160]);
	assert_eq!(meters, Telemetry::default());
}

/// The real transform of a unit impulse is a phasor. Every phase exercises a different
/// deinterleave, rotation and mirror pair, including the self-mirror at bin 40.
#[test]
fn impulse_spectra_and_partition_support() {
	// A unit impulse passes through two radix-4 rotations, a radix-5 rotation and
	// the real split. Allow one f32 epsilon per stage on each real component.
	let tolerance = 4.0 * f64::from(f32::EPSILON);
	for at in 0..160 {
		let mut impulse = [0.0; 160];
		impulse[at] = 1.0;
		let mut bins = api::forward(&impulse);
		for k in 0..=80 {
			let phase = -std::f64::consts::TAU * (at * k) as f64 / 160.0;
			let (im, re) = phase.sin_cos();
			assert!((f64::from(bins.re[k]) - re).abs() < tolerance, "real at {at}, bin {k}");
			assert!(
				(f64::from(bins.im[k]) - im).abs() < tolerance,
				"imaginary at {at}, bin {k}"
			);
		}
		assert_eq!(bins.re[81..], [0.0; 7]);
		assert_eq!(bins.im[81..], [0.0; 7]);
		// These components carry no information in a real signal.
		bins.im[0] = 1.0;
		bins.im[80] = -1.0;
		for (got, want) in api::inverse(&bins).into_iter().zip(impulse) {
			assert!(f64::from(got - want).abs() < tolerance, "inverse at {at}");
		}
		api::constrain(&mut bins);
		if at >= 80 {
			impulse.fill(0.0);
		}
		for (got, want) in api::inverse(&bins).into_iter().zip(impulse) {
			assert!(f64::from(got - want).abs() < 2.0 * tolerance, "constraint at {at}");
		}
	}
}
