//! Calls in synthetic rooms, through the public path. Each bound is a few decibels short of what was
//! measured when it was written, so that it catches a regression and not a change of rounding.
#![forbid(unsafe_code)]
use kodecs_aec::{AudioProcessor, Channels, Config, Error, FrameRate, Stream};
use kodecs_aec_harness::scene::*;

const S: usize = 16000;
/// What the canceller, noise suppression and the limiter delay 16 kHz capture by.
const LATENCY: usize = 176;

fn seconds(range: std::ops::Range<f64>) -> std::ops::Range<usize> {
	(range.start * S as f64) as usize..(range.end * S as f64) as usize
}

/// How far the output is below capture.
fn reduction(capture: &[f32], output: &[f32], range: std::ops::Range<f64>) -> f64 {
	let range = seconds(range);
	decibels(power(&capture[range.clone()]), power(&output[range]))
}

/// The loudest 50 ms of the output, relative to full scale.
fn loudest(output: &[f32], range: std::ops::Range<f64>) -> f64 {
	output[seconds(range)]
		.chunks(800)
		.map(|x| decibels(power(x), 1.0))
		.fold(f64::MIN, f64::max)
}

fn hiss(len: usize) -> Vec<f32> {
	noise(3, len, 0.0003)
}

#[test]
fn cancels_in_short_and_long_rooms() {
	let far = speech(1, S, 5 * S, 0.1);
	for (delay_ms, rt60, linear, total) in [(20, 0.2, 22.0, 45.0), (150, 0.5, 9.0, 45.0), (400, 0.3, 15.0, 45.0)] {
		let echo = convolve(&far, &room(4, S, delay_ms * 16, rt60, 0.5));
		let mic = mix(&[&echo, &hiss(5 * S)]);
		let call = call(FrameRate::Khz16, &[&far], &[&mic], |_| 1);
		let out = &call.output[0];
		// Nothing audible even before the filter converged.
		let early = reduction(&mic, out, 0.0..1.0);
		assert!(early > 30.0, "{delay_ms} ms: {early} dB in the first second");
		let late = reduction(&mic, out, 2.0..5.0);
		assert!(late > total, "{delay_ms} ms: {late} dB");
		let last = call.telemetry.last().unwrap();
		assert!(f64::from(last.erle_db) > linear, "{last:?}");
		assert!((last.delay_ms - delay_ms as f32).abs() < 1.0, "{last:?}");
		// The room returns about as much as the talker, by its reflections.
		let expected = decibels(power(&far[S..]), power(&echo[S..]));
		assert!(
			(f64::from(last.echo_return_loss_db) - expected).abs() < 5.0,
			"{last:?} {expected}"
		);
		assert!(!last.echo_saturated);
	}
}

#[test]
fn converges_within_half_a_second_on_noise() {
	let far = noise(9, S, 0.1);
	let mic = mix(&[&convolve(&far, &room(4, S, 320, 0.1, 0.5)), &hiss(S)]);
	let call = call(FrameRate::Khz16, &[&far], &[&mic], |_| 1);
	let erle = call.telemetry[99].erle_db;
	assert!(erle > 15.0, "{erle}");
	let reached = call.telemetry.iter().position(|t| t.erle_db > 10.0).unwrap();
	assert!(reached < 55, "took {reached} frames");
	// The suppressor covers for the filter until then.
	let early = reduction(&mic, &call.output[0], 0.0..0.2);
	assert!(early > 45.0, "{early} dB");
}

#[test]
fn double_talk_keeps_near_end_speech() {
	let len = 9 * S;
	let far = speech(1, S, len, 0.1);
	let mut near = speech(2, S, len, 0.05);
	near[..3 * S].fill(0.0);
	near[7 * S..].fill(0.0);
	for (seed, rt60, better, distortion) in [(4, 0.2, 12.0, 10.0), (5, 0.3, 9.0, 16.0)] {
		let echo = convolve(&far, &room(seed, S, 320, rt60, 0.5));
		let mic = mix(&[&echo, &near, &hiss(len)]);
		let both = call(FrameRate::Khz16, &[&far], &[&mic], |_| 1);
		// The same without echo has the same filters, so what differs is echo or lost speech.
		let clean = mix(&[&near, &hiss(len)]);
		let alone = call(FrameRate::Khz16, &[&vec![0.0; len]], &[&clean], |_| 1);
		let range = seconds(3.5..7.0);
		let (wanted, got) = (&alone.output[0][range.clone()], &both.output[0][range.clone()]);
		let (before, after) = (fidelity(&near[range.clone()], &mic[range]), fidelity(wanted, got));
		assert!(after > before + better, "{after} dB from {before} dB");
		// A canceller that ducks near-end speech has much less of it left.
		let kept = decibels(power(got), power(wanted));
		assert!(kept.abs() < 2.0, "{kept} dB");
		let spectral = spectral_distortion(wanted, got, S);
		assert!(spectral < distortion, "{spectral} dB");
		// The filter still has the echo path as soon as the near end stops.
		let after = reduction(&mic, &both.output[0], 7.3..9.0);
		assert!(after > 30.0, "{after} dB");
	}
}

#[test]
fn loud_double_talk_does_not_diverge_the_filter() {
	let len = 9 * S;
	let far = speech(1, S, len, 0.1);
	let echo = convolve(&far, &room(4, S, 320, 0.2, 0.5));
	// Ten decibels above the echo, once the filter has converged or before it could.
	for (from, passes) in [(2, 2), (0, 4)] {
		let mut near = speech(2, S, len, 0.3);
		near[..from * S].fill(0.0);
		near[7 * S..].fill(0.0);
		let mic = mix(&[&echo, &near, &hiss(len)]);
		let call = call(FrameRate::Khz16, &[&far], &[&mic], |_| 1);
		for second in 0..7 {
			let gain = -reduction(&mic, &call.output[0], f64::from(second)..f64::from(second + 1));
			assert!(gain < 0.5, "second {second}: {gain} dB");
			// The limiter takes some of the loudest syllables.
			assert!(
				second < passes || gain > -6.0,
				"from {from}, second {second}: {gain} dB"
			);
		}
		let after = reduction(&mic, &call.output[0], 7.5..9.0);
		assert!(after > 20.0, "{after} dB");
	}
}

#[test]
fn near_end_speech_alone_passes_unchanged() {
	let near = mix(&[&speech(2, S, 3 * S, 0.05), &hiss(3 * S)]);
	let call = call(FrameRate::Khz16, &[&vec![0.0; 3 * S]], &[&near], |_| 1);
	// The 60 Hz blockers turn the phase of the lowest partials, so compare spectra.
	let output = &call.output[0][LATENCY..];
	let distortion = spectral_distortion(&near[..output.len()], output, S);
	assert!(distortion < 0.6, "{distortion} dB");
	let last = call.telemetry.last().unwrap();
	assert_eq!((last.erle_db, last.delay_ms, last.echo_return_loss_db), (0.0, 0.0, 0.0));
}

#[test]
fn bypassed_echo_cancellation_still_tracks_delay_without_echo_metrics() {
	let far = speech(1, S, 5 * S, 0.1);
	let mic = convolve(&far, &room(4, S, 320, 0.2, 0.5));
	let stream = Stream::new(FrameRate::Khz16, Channels::Mono);
	let mut config = Config::render(stream).capture(stream);
	config.echo_cancellation = false;
	let dsp = AudioProcessor::new(config).unwrap();
	let call = call_with(dsp, stream.rate, &[&far], &[&mic], |_| 1);
	for t in &call.telemetry {
		assert_eq!((t.erle_db, t.echo_return_loss_db, t.echo_saturated), (0.0, 0.0, false));
	}
	let last = call.telemetry.last().unwrap();
	assert!(last.delay_ms > 10.0, "{last:?}");
}

#[test]
fn cancels_stereo_render_in_each_capture_channel() {
	let len = 6 * S;
	let (a, b) = (speech(1, S, len, 0.1), speech(8, S, len, 0.1));
	let scaled = |x: &[f32], gain: f32| -> Vec<f32> { x.iter().map(|x| x * gain).collect() };
	let left = mix(&[&a, &scaled(&b, 0.5)]);
	let right = mix(&[&b, &scaled(&a, 0.3)]);
	let hear = |seeds: [u64; 2], delays: [usize; 2]| {
		let l = convolve(&left, &room(seeds[0], S, delays[0], 0.2, 0.4));
		mix(&[
			&l,
			&convolve(&right, &room(seeds[1], S, delays[1], 0.2, 0.3)),
			&hiss(len),
		])
	};
	let near = {
		let mut near = speech(2, S, len, 0.05);
		near[..4 * S].fill(0.0);
		near
	};
	// Only the first microphone has someone in front of it.
	let first = mix(&[&hear([4, 5], [320, 400]), &near]);
	let second = hear([6, 7], [350, 300]);
	let both = call(FrameRate::Khz16, &[&left, &right], &[&first, &second], |_| 1);
	for (mic, out) in [(&first, &both.output[0]), (&second, &both.output[1])] {
		let echo = reduction(mic, out, 1.5..4.0);
		assert!(echo > 35.0, "{echo} dB");
	}
	let quiet = reduction(&second, &both.output[1], 4.0..6.0);
	assert!(quiet > 35.0, "{quiet} dB");
	let range = seconds(4.0..6.0);
	let heard = LATENCY..range.len();
	let kept = decibels(power(&both.output[0][range.clone()][heard]), power(&near[range]));
	// Near-end speech is some 10 dB below two loudspeakers here, which costs its weakest parts.
	assert!((-6.0..1.0).contains(&kept), "{kept} dB");
	let erle = both.telemetry[399].erle_db;
	assert!(erle > 12.0, "{erle}");
}

#[test]
fn suppresses_what_a_distorting_speaker_adds() {
	let len = 7 * S;
	let far = speech(1, S, len, 0.1);
	let loud: Vec<f32> = far.iter().map(|x| 1.5 * x).collect();
	let echo = convolve(&saturate(&loud, 0.25), &room(4, S, 320, 0.2, 0.5));
	let mut near = speech(2, S, len, 0.05);
	near[..4 * S].fill(0.0);
	let mic = mix(&[&echo, &near, &hiss(len)]);
	let call = call(FrameRate::Khz16, &[&far], &[&mic], |_| 1);
	let linear = call.telemetry[399].erle_db;
	let total = reduction(&mic, &call.output[0], 1.0..4.0);
	// No linear filter finds the harmonics.
	assert!(linear < 18.0, "{linear} dB");
	assert!(total > 18.0, "{total} dB");
	let range = seconds(4.0..7.0);
	let delayed = &call.output[0][range.start + LATENCY..];
	let kept = decibels(power(delayed), power(&near[range]));
	assert!(kept.abs() < 3.0, "{kept} dB");
}

#[test]
fn reports_capture_that_clips() {
	let far = speech(1, S, 3 * S, 0.1);
	let mic: Vec<f32> = convolve(&far, &room(4, S, 320, 0.2, 0.5))
		.iter()
		.map(|x| (8.0 * x).clamp(-1.0, 1.0))
		.collect();
	let loud = call(FrameRate::Khz16, &[&far], &[&mic], |_| 1);
	assert!(loud.telemetry.iter().filter(|t| t.echo_saturated).count() > 100);
	let total = reduction(&mic, &loud.output[0], 1.0..3.0);
	assert!(total > 20.0, "{total} dB");
	// Near-end speech that clips by itself is no echo.
	let alone = call(FrameRate::Khz16, &[&vec![0.0; 3 * S]], &[&mic], |_| 1);
	assert!(alone.telemetry.iter().all(|t| !t.echo_saturated));
}

#[test]
fn follows_a_delay_that_jumps() {
	let len = 6 * S;
	let far = speech(1, S, len, 0.1);
	for (from, to) in [(150, 270), (270, 150), (40, 400)] {
		let mut echo = convolve(&far, &room(4, S, from * 16, 0.3, 0.5));
		echo[3 * S..].copy_from_slice(&convolve(&far, &room(4, S, to * 16, 0.3, 0.5))[3 * S..]);
		let mic = mix(&[&echo, &hiss(len)]);
		let call = call(FrameRate::Khz16, &[&far], &[&mic], |_| 1);
		let out = &call.output[0];
		let last = call.telemetry.last().unwrap();
		assert!((last.delay_ms - to as f32).abs() < 1.0, "{from} to {to}: {last:?}");
		// Echo passes only until the canceller sees that its estimate is not in capture any more.
		let burst = out[seconds(3.0..6.0)]
			.chunks(160)
			.filter(|x| decibels(power(x), 1.0) > -40.0)
			.count();
		assert!(burst < 40, "{from} to {to}: {burst} frames");
		let after = reduction(&mic, out, 4.2..6.0);
		assert!(after > 35.0, "{from} to {to}: {after} dB");
	}
}

#[test]
fn tolerates_playback_and_capture_clocks_that_drift() {
	// Twenty seconds at 200 ppm are 4 ms, and an extra or a missing render frame every fifty seconds.
	let len = 20 * S;
	let run = |talker: u64, ppm: f64, least: f64, burst: f64| {
		let far = speech(talker, S, len, 0.1);
		let echo = convolve(&skew(&far, ppm), &room(4, S, 2400, 0.3, 0.5));
		let mic = mix(&[&echo, &hiss(len)]);
		let steady = call(FrameRate::Khz16, &[&far], &[&mic], |_| 1);
		let total = reduction(&mic, &steady.output[0], 1.0..20.0);
		assert!(total > least, "{talker} at {ppm} ppm: {total} dB");
		let peak = loudest(&steady.output[0], 1.0..20.0);
		assert!(peak < burst, "{talker} at {ppm} ppm: {peak} dB");
		// Render calls come by the playback clock, here much faster so that some are extra or missing.
		// They only change how far ahead of capture render is.
		let due = |frame: usize| (frame as f64 * (1.0 + 10.0 * ppm * 1e-6) + 0.5) as usize;
		let pace = |i: usize| if i == 0 { 5 } else { due(i) - due(i - 1) };
		let paced = call(FrameRate::Khz16, &[&far], &[&mic], pace);
		let total = reduction(&mic, &paced.output[0], 1.0..18.0);
		assert!(total > 20.0, "{talker} at {ppm} ppm paced: {total} dB");
	};
	std::thread::scope(|scope| {
		for talker in [1, 11, 12, 13] {
			for (ppm, least, burst) in [
				(-100.0, 29.0, -29.0),
				(100.0, 29.0, -29.0),
				(-200.0, 20.0, -20.0),
				(200.0, 20.0, -20.0),
			] {
				scope.spawn(move || run(talker, ppm, least, burst));
			}
		}
	});
}

#[test]
fn takes_calls_that_come_late_or_in_bursts() {
	let len = 5 * S;
	let far = speech(1, S, len, 0.1);
	let mic = mix(&[&convolve(&far, &room(4, S, 60 * 16, 0.3, 0.5)), &hiss(len)]);
	let bursts = |i: usize| match i % 7 {
		0 | 1 => 0,
		2 => 3,
		_ => 1,
	};
	let call = call(FrameRate::Khz16, &[&far], &[&mic], bursts);
	let total = reduction(&mic, &call.output[0], 1.0..5.0);
	assert!(total > 45.0, "{total} dB");
}

#[test]
fn keeps_the_delay_while_render_stops() {
	let len = 6 * S;
	let mut far = speech(1, S, len, 0.1);
	far[2 * S..4 * S].fill(0.0);
	let mic = mix(&[&convolve(&far, &room(4, S, 200 * 16, 0.2, 0.5)), &hiss(len)]);
	// The application makes no render calls for the two silent seconds.
	let spoken = [&far[..2 * S], &far[4 * S..]].concat();
	let call = call(FrameRate::Khz16, &[&spoken], &[&mic], |i| {
		usize::from(!(200..400).contains(&i))
	});
	let resumed = reduction(&mic, &call.output[0], 4.0..5.0);
	assert!(resumed > 25.0, "{resumed} dB");
	assert!(call.telemetry[200..].iter().all(|t| (t.delay_ms - 200.0).abs() < 2.0));
}

#[test]
fn leaves_the_noise_of_the_room() {
	let len = 6 * S;
	let mut far = speech(1, S, len, 0.1);
	far[..2 * S].fill(0.0);
	let background = noise(7, len, 0.003);
	let mic = mix(&[&convolve(&far, &room(4, S, 320, 0.2, 0.5)), &background]);
	let call = call(FrameRate::Khz16, &[&far], &[&mic], |_| 1);
	// Neither pumping nor holes: each 50 ms is about as loud as the noise.
	for (i, x) in call.output[0][seconds(2.5..6.0)].chunks(800).enumerate() {
		let level = decibels(power(x), power(&background));
		assert!((-7.0..6.0).contains(&level), "{level} dB at {i}");
	}
}

#[test]
fn works_at_every_rate_and_mutes_the_high_bands() {
	for (render, capture) in [
		(FrameRate::Khz48, FrameRate::Khz48),
		(FrameRate::Khz32, FrameRate::Khz48),
	] {
		let rate = 100 * capture.frame_samples();
		let step = 100 * render.frame_samples();
		let mut dsp = AudioProcessor::new(
			Config::render(Stream::new(render, Channels::Mono)).capture(Stream::new(capture, Channels::Mono)),
		)
		.unwrap();
		dsp.set_noise_suppression_aggressiveness(0.0).unwrap();
		dsp.set_agc_target_level(0.0).unwrap();
		// The same tones at both rates, one in each band, and an echo at once.
		let tone = |i: usize, rate: usize| -> f32 {
			let t = i as f64 / rate as f64;
			let sum: f64 = [700.0, 5100.0, 11300.0]
				.iter()
				.map(|f| (std::f64::consts::TAU * f * t).sin())
				.sum();
			(0.05 * sum) as f32
		};
		let (mut heard, mut left) = (0.0, 0.0);
		for frame in 0..200 {
			let n = render.frame_samples();
			let far: Vec<f32> = (0..n).map(|i| tone(frame * n + i, step)).collect();
			dsp.process_render(&[&far]).unwrap();
			let n = capture.frame_samples();
			let mut mic: Vec<f32> = (0..n).map(|i| 0.5 * tone(frame * n + i, rate)).collect();
			let before = power(&mic);
			dsp.process_capture(&mut [&mut mic]).unwrap();
			if frame >= 100 {
				heard += before;
				left += power(&mic);
			}
		}
		let total = decibels(heard, left);
		assert!(total > 25.0, "{render:?} {capture:?}: {total} dB");
	}
}

#[test]
fn bad_samples_leave_the_filters_alone() {
	let far = speech(1, S, 2 * S, 0.1);
	let mic = mix(&[&convolve(&far, &room(4, S, 320, 0.2, 0.5)), &hiss(2 * S)]);
	let mut dsp = AudioProcessor::new(
		Config::render(Stream::new(FrameRate::Khz16, Channels::Mono))
			.capture(Stream::new(FrameRate::Khz16, Channels::Mono)),
	)
	.unwrap();
	let mut control = dsp.clone();
	for (i, (x, y)) in far
		.as_chunks::<160>()
		.0
		.iter()
		.zip(mic.as_chunks::<160>().0)
		.enumerate()
	{
		for (bad, error) in [
			(f32::NAN, Error::NonFinite),
			(f32::INFINITY, Error::NonFinite),
			(65537.0, Error::OutOfRange),
		] {
			let mut broken = y.to_vec();
			broken[i % 160] = bad;
			let copy = broken.clone();
			assert_eq!(dsp.process_render(&[&broken]), Err(error));
			assert_eq!(dsp.process_capture(&mut [&mut broken]), Err(error));
			assert!(broken.iter().zip(&copy).all(|(a, b)| a.to_bits() == b.to_bits()));
		}
		let mut outputs = [y.to_vec(), y.to_vec()];
		for (dsp, output) in [&mut dsp, &mut control].into_iter().zip(&mut outputs) {
			dsp.process_render(&[x]).unwrap();
			dsp.process_capture(&mut [output]).unwrap();
		}
		assert_eq!(outputs[0], outputs[1]);
	}
	assert_eq!(dsp.telemetry(), control.telemetry());
	assert!(dsp.telemetry().erle_db > 10.0);
}

#[test]
fn recovers_from_the_loudest_samples() {
	let far = speech(1, S, 6 * S, 0.1);
	let echo = convolve(&far, &room(4, S, 320, 0.2, 0.5));
	let mut dsp = AudioProcessor::new(
		Config::render(Stream::new(FrameRate::Khz16, Channels::Mono))
			.capture(Stream::new(FrameRate::Khz16, Channels::Mono)),
	)
	.unwrap();
	dsp.set_noise_suppression_aggressiveness(0.0).unwrap();
	dsp.set_agc_target_level(0.0).unwrap();
	let mut left = 0.0;
	for (i, (x, y)) in far
		.as_chunks::<160>()
		.0
		.iter()
		.zip(echo.as_chunks::<160>().0)
		.enumerate()
	{
		let (mut x, mut y) = (x.to_vec(), y.to_vec());
		if i == 100 {
			x.fill(65536.0);
			y.iter_mut()
				.enumerate()
				.for_each(|(i, y)| *y = if i % 2 == 0 { 65536.0 } else { -65536.0 });
		}
		dsp.process_render(&[&x]).unwrap();
		dsp.process_capture(&mut [&mut y]).unwrap();
		assert!(y.iter().all(|x| x.abs() < 1.0));
		if i >= 500 {
			left += power(&y) / 100.0;
		}
	}
	let total = decibels(power(&echo[5 * S..]), left);
	assert!(total > 50.0, "{total} dB");
}

#[test]
fn talking_on_a_headset_stays_full_duplex() {
	let len = 8 * S;
	let far = speech(1, S, len, 0.1);
	let near = mix(&[&speech(2, S, len, 0.05), &hiss(len)]);
	let both = call(FrameRate::Khz16, &[&far], &[&near], |_| 1);
	let alone = call(FrameRate::Khz16, &[&vec![0.0; len]], &[&near], |_| 1);
	let range = seconds(3.0..8.0);
	let (wanted, got) = (&alone.output[0][range.clone()], &both.output[0][range]);
	let kept = decibels(power(got), power(wanted));
	assert!(kept > -1.0, "{kept} dB");
	let distortion = spectral_distortion(wanted, got, S);
	assert!(distortion < 3.0, "{distortion} dB");
	assert_eq!(both.telemetry.last().unwrap().erle_db, 0.0);
}

#[test]
fn hears_when_a_headset_is_unplugged_or_plugged_in() {
	let len = 8 * S;
	let far = speech(1, S, len, 0.1);
	for delay in [20, 200] {
		let mut echo = convolve(&far, &room(4, S, delay * 16, 0.2, 0.5));
		echo[..4 * S].fill(0.0);
		let mic = mix(&[&echo, &hiss(len)]);
		let unplugged = call(FrameRate::Khz16, &[&far], &[&mic], |_| 1);
		let burst = unplugged.output[0][4 * S..]
			.chunks(160)
			.filter(|x| decibels(power(x), 1.0) > -40.0)
			.count();
		assert!(burst < 50, "{delay} ms: {burst} frames");
		let after = reduction(&mic, &unplugged.output[0], 5.5..8.0);
		assert!(after > 40.0, "{delay} ms: {after} dB");
	}
	let mut echo = convolve(&far, &room(4, S, 320, 0.2, 0.5));
	echo[4 * S..].fill(0.0);
	let near = speech(2, S, len, 0.05);
	let mic = mix(&[&echo, &near, &hiss(len)]);
	let plugged = call(FrameRate::Khz16, &[&far], &[&mic], |_| 1);
	// Under double talk the linear filter alone gets less far, and then there is nothing to report.
	assert!(plugged.telemetry[399].erle_db > 5.0);
	assert_eq!(plugged.telemetry[799].erle_db, 0.0);
	let range = seconds(6.0..8.0);
	let kept = decibels(power(&plugged.output[0][range.clone()]), power(&near[range]));
	assert!(kept > -2.0, "{kept} dB");
}

/// Frames of a call after three seconds in which more than faint echo passes.
fn leaks(call: &Call) -> usize {
	call.output[0][3 * S..]
		.chunks(160)
		.filter(|x| decibels(power(x), 1.0) > -45.0)
		.count()
}

#[test]
fn a_stalled_render_thread_loses_no_echo() {
	let len = 6 * S;
	let far = speech(1, S, len, 0.1);
	let mic = mix(&[&convolve(&far, &room(4, S, 320, 0.2, 0.5)), &hiss(len)]);
	// No render for some frames, and then all of it, at once or in two parts.
	for (stall, burst) in [(3, 3), (5, 5), (5, 2)] {
		let pace = |i: usize| match i {
			_ if (300..300 + stall).contains(&i) => 0,
			_ if i == 300 + stall => 1 + burst,
			_ if i == 301 + stall => 1 + stall - burst,
			_ => 1,
		};
		let call = call(FrameRate::Khz16, &[&far], &[&mic], pace);
		assert!(leaks(&call) <= stall + 5, "{stall}: {} frames", leaks(&call));
		let after = reduction(&mic, &call.output[0], 3.5..6.0);
		assert!(after > 40.0, "{stall}: {after} dB");
		let last = call.telemetry.last().unwrap();
		assert!((last.delay_ms - 20.0).abs() < 1.0 && last.erle_db > 12.0, "{last:?}");
	}
}

#[test]
fn a_capture_dropout_only_costs_a_moment() {
	let len = 8 * S;
	let far = speech(1, S, len, 0.1);
	let mic = mix(&[&convolve(&far, &room(4, S, 320, 0.2, 0.5)), &hiss(len)]);
	for lost in [5, 20, 60] {
		// Frames of capture that never come, while render goes on.
		let mic = [&mic[..3 * S], &mic[3 * S + lost * 160..]].concat();
		let call = call(
			FrameRate::Khz16,
			&[&far],
			&[&mic],
			|i| if i == 300 { 1 + lost } else { 1 },
		);
		assert!(leaks(&call) < 40, "{lost}: {} frames", leaks(&call));
		let after = reduction(&mic, &call.output[0], 4.5..7.0);
		assert!(after > 40.0, "{lost}: {after} dB");
		let last = call.telemetry.last().unwrap();
		assert!((last.delay_ms - 20.0).abs() < 1.0, "{last:?}");
	}
}

#[test]
fn finds_the_delay_of_channels_in_opposite_phase() {
	let far = speech(1, S, 3 * S, 0.1);
	let inverse: Vec<f32> = far.iter().map(|x| -x).collect();
	let mic = mix(&[&convolve(&far, &room(4, S, 3200, 0.2, 0.5)), &hiss(3 * S)]);
	let call = call(FrameRate::Khz16, &[&far, &inverse], &[&mic], |_| 1);
	let last = call.telemetry.last().unwrap();
	assert!((last.delay_ms - 200.0).abs() < 1.0 && last.erle_db > 10.0, "{last:?}");
}

#[test]
fn a_muted_microphone_teaches_nothing() {
	let len = 9 * S;
	let mut far = speech(1, S, len, 0.1);
	far[S..2 * S].fill(0.0);
	let echo = convolve(&far, &room(4, S, 320, 0.2, 0.5));
	let background = noise(7, len, 0.002);
	// Muted from the start, or once the filters converged and the noise of the room is known.
	for from in [0, 4] {
		let mut mic = mix(&[&echo, &background]);
		mic[from * S..6 * S].fill(0.0);
		let call = call(FrameRate::Khz16, &[&far], &[&mic], |_| 1);
		let out = &call.output[0];
		// Neither the echo estimate nor comfort noise, but the DC blocker still settles.
		let muted = decibels(power(&out[from * S + 1600..6 * S]), 1.0);
		assert!(muted < -120.0, "{muted} dB while muted from {from}");
		if from > 0 {
			let (before, after) = (call.telemetry[399], call.telemetry[599]);
			// The cut itself goes through the filters, as it takes the DC blocker some milliseconds.
			assert!(after.erle_db > before.erle_db - 5.0, "{before:?} {after:?}");
		}
		// Only the noise of the room is left right after, and with it neither echo nor holes.
		for (i, x) in out[6 * S + 1600..].chunks(1600).enumerate() {
			let level = decibels(power(x), power(&background));
			assert!(
				(-9.0..6.0).contains(&level) || (from == 0 && level < 6.0),
				"{level} dB at {i} from {from}"
			);
		}
		let first = decibels(power(&out[6 * S..6 * S + 1600]), 1.0);
		assert!(first < -45.0, "{first} dB");
	}
}

#[test]
fn a_drift_step_while_the_near_end_talks_keeps_the_filters() {
	let len = 8 * S;
	let mut far = speech(1, S, len, 0.1);
	far[3 * S..5 * S].fill(0.0);
	let mut near = speech(2, S, len, 0.1);
	near[..3 * S].fill(0.0);
	near[5 * S - 1600..].fill(0.0);
	let mic = mix(&[&convolve(&far, &room(4, S, 320, 0.2, 0.5)), &near, &hiss(len)]);
	// From four seconds on, render is one frame further ahead.
	let call = call(FrameRate::Khz16, &[&far], &[&mic], |i| if i == 400 { 2 } else { 1 });
	let out = &call.output[0];
	let burst = out[5 * S..]
		.chunks(160)
		.filter(|x| decibels(power(x), 1.0) > -50.0)
		.count();
	assert!(burst < 3, "{burst} frames");
	assert!(call.telemetry[499..].iter().all(|t| t.erle_db > 12.0));
	let kept = decibels(power(&out[3 * S..5 * S]), power(&near[3 * S..5 * S]));
	assert!(kept.abs() < 1.0, "{kept} dB");
}

#[test]
fn learns_the_noise_of_the_room_between_words() {
	// The far end talks from the first moment on, so the filters and the noise are learned at once.
	let len = 7 * S;
	let far = speech(1, S, len, 0.1);
	let background = noise(7, len, 0.002);
	let mic = mix(&[&convolve(&far, &room(4, S, 320, 0.2, 0.5)), &background]);
	let call = call(FrameRate::Khz16, &[&far], &[&mic], |_| 1);
	for (i, x) in call.output[0][seconds(4.0..7.0)].chunks(1600).enumerate() {
		let level = decibels(power(x), power(&background));
		assert!((-6.0..5.0).contains(&level), "{level} dB at {i}");
	}
}
