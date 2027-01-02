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
