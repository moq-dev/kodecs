//! AGC2 over talkers, noises and knocks at each rate, alone and after noise suppression.
#![forbid(unsafe_code)]

use kodecs_aec::{Agc2, AudioProcessor, Channels, Config, Error, FrameRate, Stream};
use kodecs_aec_harness::scene::{
	babble, call, call_with, colored, convolve, decibels, hum, mix, noise, pink, power, room, speech,
};

const RATES: [(FrameRate, usize); 3] = [
	(FrameRate::Khz16, 16000),
	(FrameRate::Khz32, 32000),
	(FrameRate::Khz48, 48000),
];

/// The gain at the end of each ten milliseconds, for the default target. Another channel shows it, too
/// faint to matter itself.
fn gains(rate: usize, input: &[f32]) -> Vec<f32> {
	const FAINT: f32 = 1e-9;
	let mut agc = Agc2::new();
	input
		.chunks_exact(rate / 100)
		.map(|frame| {
			let mut frame = frame.to_vec();
			let mut probe = vec![FAINT; frame.len()];
			agc.process(&mut [&mut frame, &mut probe]).unwrap();
			probe[probe.len() - 1] / FAINT
		})
		.collect()
}

fn range(gains: &[f32]) -> (f32, f32) {
	gains
		.iter()
		.fold((f32::MAX, 0.0), |(low, high), x| (low.min(*x), high.max(*x)))
}

/// A talker in a quiet room.
fn talker(seed: u64, rate: usize, len: usize, rms: f64) -> Vec<f32> {
	mix(&[&speech(seed, rate, len, rms), &noise(seed + 90, len, 0.0005)])
}

/// Add a knock of 50 ms.
fn knock(to: &mut [f32], rate: usize) {
	for (i, (x, y)) in to.iter_mut().zip(noise(4, rate / 20, 0.4)).enumerate() {
		*x += y * (-(i as f32) / (0.015 * rate as f32)).exp();
	}
}

#[test]
fn talkers_reach_the_target_at_every_rate() {
	for (_, rate) in RATES {
		// The level of the talker, and the RMS that comes out after ten seconds. The faintest talkers get
		// the most gain there is.
		for (rms, low, high) in [
			(0.015, 0.045, 0.075),
			(0.04, 0.08, 0.15),
			(0.125, 0.08, 0.16),
			(0.3, 0.09, 0.17),
		] {
			for seed in 1..=4 {
				let input = talker(seed, rate, 20 * rate, rms);
				let gains = gains(rate, &input);
				let output: Vec<f32> = input
					.chunks_exact(rate / 100)
					.zip(&gains)
					.flat_map(|(frame, gain)| frame.iter().map(move |x| x * gain))
					.collect();
				let after = power(&output[10 * rate..]).sqrt();
				println!("{rate} {rms} {seed}: {after:.3} {:.2?}", range(&gains[1000..]));
				assert!(
					after > low && after < high,
					"talker {seed} at {rms} and {rate} Hz: {after}"
				);
			}
		}
	}
}

#[test]
fn background_noise_is_never_raised() {
	for (_, rate) in RATES {
		let len = 15 * rate;
		let mut inputs: Vec<(String, Vec<f32>)> = [0.0, 0.5, 0.8, 0.9, 0.93, 0.97, 0.99]
			.iter()
			.map(|x| (format!("noise of {x}"), colored(8, len, *x, 0.03)))
			.collect();
		inputs.push(("pink".into(), pink(5, rate, len, 0.03)));
		inputs.push(("babble".into(), babble(3, rate, len, 16, 0.03)));
		inputs.push(("hum".into(), hum(rate, len, 0.03)));
		let mut step = noise(9, len, 0.005);
		for x in &mut step[5 * rate..] {
			*x *= 6.0;
		}
		inputs.push(("a step".into(), step));
		// Quiet at first, as a filter that fades in, and later muted.
		let mut muted = noise(10, len, 0.03);
		muted[..rate / 200].fill(0.0);
		muted[6 * rate + 7..9 * rate + 7].fill(0.0);
		inputs.push(("a mute".into(), muted));
		for (name, input) in inputs {
			let (_, high) = range(&gains(rate, &input));
			println!("{rate} {name}: {high:.2}");
			assert!(high < 1.05, "{name} at {rate} Hz: {high}");
		}
	}
}

#[test]
fn noise_that_starts_in_a_quiet_room_is_not_raised() {
	for (_, rate) in RATES {
		let len = 15 * rate;
		let room = noise(11, len, 0.0005);
		let mut inputs: Vec<(String, Vec<f32>)> = [0.0, 0.5, 0.8, 0.9, 0.93, 0.97]
			.iter()
			.map(|x| (format!("noise of {x}"), colored(8, len, *x, 0.02)))
			.collect();
		inputs.push(("pink".into(), pink(5, rate, len, 0.02)));
		inputs.push(("hum".into(), hum(rate, len, 0.02)));
		for (name, sound) in inputs {
			for start in [0.1, 0.3, 5.0] {
				let from = (start * rate as f64) as usize;
				let mut input = room.clone();
				input[from..].copy_from_slice(&sound[from..]);
				// Alone, with a knock as it starts, and with one a second later.
				for knocks in [None, Some(from), Some(from + rate)] {
					let mut input = input.clone();
					if let Some(at) = knocks {
						knock(&mut input[at..], rate);
					}
					let (_, high) = range(&gains(rate, &input));
					println!("{rate} {name} from {start}: {high:.2}");
					assert!(
						high < 1.05,
						"{name} at {rate} Hz from {start} s, knock at {knocks:?}: {high}"
					);
				}
			}
		}
	}
}

#[test]
fn gain_holds_through_silence_and_a_muted_microphone() {
	for (_, rate) in RATES {
		for level in [0.0, 0.0005] {
			let mut input = talker(1, rate, 30 * rate, 0.04);
			input[10 * rate..20 * rate].copy_from_slice(&noise(7, 10 * rate, level));
			let gains = gains(rate, &input);
			let (low, high) = range(&gains[1050..2000]);
			println!("{rate} {level}: {low:.3} {high:.3}");
			// A last phrase that never dipped may lower the gain, and that wears off in the silence.
			assert!(low > 1.5 && high < 1.12 * low, "{rate} Hz: {low} to {high}");
		}
	}
}

#[test]
fn clicks_and_knocks_move_the_gain_by_less_than_two_decibels() {
	for (_, rate) in RATES {
		let input = talker(1, rate, 14 * rate, 0.04);
		let calm = gains(rate, &input);
		let mut click = input.clone();
		click[10 * rate + 77] = 0.8;
		// A knock, and one that lands in a pause.
		let knocked = |at: usize| {
			let mut knocked = input.clone();
			knock(&mut knocked[at..], rate);
			knocked
		};
		let quiet = |i: &usize| power(&input[i * rate / 100 - rate / 20..i * rate / 100 + rate / 20]) < 1e-6;
		let pause = (1000..1300).find(quiet).unwrap() * rate / 100;
		for (name, input) in [
			("click", click),
			("knock", knocked(10 * rate)),
			("knock in a pause", knocked(pause)),
		] {
			let ratios: Vec<f32> = gains(rate, &input).iter().zip(&calm).map(|(a, b)| a / b).collect();
			let (low, high) = range(&ratios);
			println!("{rate} {name}: {low:.3} {high:.3}");
			assert!(low > 0.8 && high < 1.02, "{name} at {rate} Hz: {low} to {high}");
			assert!(ratios[..1000].iter().all(|x| *x == 1.0));
		}
	}
}

#[test]
fn a_loud_talker_does_not_leave_a_quiet_one_behind() {
	for (_, rate) in RATES {
		let input = [talker(1, rate, 10 * rate, 0.3), talker(2, rate, 12 * rate, 0.04)].concat();
		let gains = gains(rate, &input);
		println!("{rate}: {:.2} {:.2} {:.2}", gains[999], gains[1700], gains[2199]);
		assert!(
			gains[999] < 0.6 && range(&gains[1800..]).0 > 1.3,
			"{rate} Hz: {:?}",
			range(&gains[1800..])
		);
	}
}

#[test]
fn no_target_lets_the_gain_glide_back_to_one() {
	let input = talker(3, 16000, 12 * 16000, 0.02);
	let mut agc = Agc2::new();
	for (i, frame) in input.as_chunks::<160>().0.iter().enumerate() {
		if i == 800 {
			agc.set_target_level(0.0).unwrap();
		}
		let mut leveled = *frame;
		agc.process(&mut [&mut leveled]).unwrap();
		if i == 799 {
			assert!(power(&leveled) > 4.0 * power(frame));
		}
		if i > 900 {
			assert_eq!(leveled, *frame);
		}
	}
}

#[test]
fn channels_share_one_gain_and_it_is_smooth() {
	let input = talker(3, 48000, 6 * 48000, 0.02);
	let mut agc = Agc2::new();
	let mut alone = Agc2::new();
	let mut last = 1.0;
	for frame in input.as_chunks::<480>().0 {
		// The gain is as if the louder channel were the only one.
		let (mut left, mut right) = (*frame, frame.map(|x| -0.5 * x));
		let mut only = *frame;
		agc.process(&mut [&mut right, &mut left]).unwrap();
		alone.process(&mut [&mut only]).unwrap();
		assert_eq!(left, only);
		for ((x, y), z) in left.iter().zip(&right).zip(frame) {
			assert_eq!(-0.5 * x, *y);
			if z.abs() > 1e-3 {
				let gain = x / z;
				// 20 dB a second is 2.3% in a frame, and few samples in a row are faint.
				assert!((gain / last - 1.0).abs() < 0.03, "{last} to {gain}");
				last = gain;
			}
		}
	}
	assert!(last > 2.0);
}

#[test]
fn invalid_input_changes_nothing() {
	let input = talker(1, 16000, 2 * 16000, 0.04);
	for (bad, error) in [
		(f32::NAN, Error::NonFinite),
		(f32::NEG_INFINITY, Error::NonFinite),
		(65537.0, Error::OutOfRange),
	] {
		let (mut agc, mut control) = (Agc2::new(), Agc2::new());
		for frame in input.as_chunks::<160>().0 {
			let (mut left, mut broken) = (*frame, *frame);
			broken[159] = bad;
			assert_eq!(agc.process(&mut [&mut left, &mut broken]), Err(error));
			assert_eq!((left, &broken[..159]), (*frame, &frame[..159]));
			let (mut a, mut b) = (*frame, *frame);
			agc.process(&mut [&mut a]).unwrap();
			control.process(&mut [&mut b]).unwrap();
			assert_eq!(a, b);
		}
	}
	let mut agc = Agc2::new();
	assert_eq!(agc.process(&mut []), Err(Error::InvalidChannels));
	assert_eq!(agc.process(&mut [&mut [0.0; 161]]), Err(Error::InvalidFrameLength));
	assert_eq!(
		agc.process(&mut [&mut [0.0; 160], &mut [0.0; 320]]),
		Err(Error::InvalidFrameLength)
	);
	for (target, error) in [
		(f32::NAN, Error::NonFinite),
		(-0.1, Error::OutOfRange),
		(1.1, Error::OutOfRange),
	] {
		assert_eq!(agc.set_target_level(target), Err(error));
	}
	assert_eq!(agc.target_level(), 0.125);
}

/// The output of a new processor for one channel.
fn capture(rate: FrameRate, input: &[f32]) -> Vec<f32> {
	let mut dsp = AudioProcessor::new(
		Config::render(Stream::new(rate, Channels::Mono)).capture(Stream::new(rate, Channels::Mono)),
	)
	.unwrap();
	let mut output = input.to_vec();
	for frame in output.chunks_exact_mut(rate.frame_samples()) {
		dsp.process_capture(&mut [frame]).unwrap();
	}
	output
}

#[test]
fn the_whole_capture_path_quiets_noise_and_raises_a_talker() {
	for (kind, rate) in RATES {
		let len = 20 * rate;
		for (name, background) in [
			("white", noise(1, len, 0.03)),
			("ventilation", colored(3, len, 0.9, 0.03)),
			("fan", colored(4, len, 0.97, 0.03)),
			("pink", pink(5, rate, len, 0.03)),
			("babble", babble(6, rate, len, 16, 0.03)),
		] {
			// Every five seconds from the third second on.
			let output = capture(kind, &background);
			for (i, (x, y)) in background.chunks_exact(rate).zip(output.chunks_exact(rate)).enumerate() {
				assert!(power(y) < 1.05 * power(x), "{name} at {rate} Hz in second {i}");
			}
			let parts: Vec<f64> = (0..3)
				.map(|i| (3 + 5 * i) * rate..(8 + 5 * i) * rate)
				.map(|part| decibels(power(&background[part.clone()]), power(&output[part])))
				.collect();
			println!("{rate} {name}: {parts:.1?}");
			let least = 14.0;
			assert!(parts.iter().all(|part| *part > least), "{name} at {rate} Hz: {parts:?}");
		}
		let input = mix(&[&speech(2, rate, len, 0.03), &colored(4, len, 0.97, 0.003)]);
		let raised = decibels(power(&capture(kind, &input)[10 * rate..]), power(&input[10 * rate..]));
		println!("{rate} talker: {raised:.1}");
		assert!(raised > 6.0, "{rate} Hz: {raised} dB");
	}
}

#[test]
fn noise_that_fades_under_suppression_is_not_raised() {
	// Noise suppression takes a second to learn a fan that starts, and then fades it.
	let rate = 16000;
	let len = 12 * rate;
	let capture = |input: &[f32], target: f32| {
		let stream = Stream::new(FrameRate::Khz16, Channels::Mono);
		let mut dsp = AudioProcessor::new(Config::render(stream).capture(stream)).unwrap();
		dsp.set_agc_target_level(target).unwrap();
		let mut output = input.to_vec();
		for frame in output.as_chunks_mut::<160>().0 {
			dsp.process_capture(&mut [frame]).unwrap();
		}
		output
	};
	for (name, sound) in [
		("white", noise(8, len, 0.02)),
		("air", colored(8, len, 0.5, 0.02)),
		("ventilation", colored(8, len, 0.9, 0.02)),
		("fan", colored(8, len, 0.97, 0.02)),
		("pink", pink(5, rate, len, 0.02)),
		("hum", hum(rate, len, 0.02)),
	] {
		for start in [0.1, 0.3, 5.0] {
			let mut input = noise(11, len, 0.0005);
			let from = (start * rate as f64) as usize;
			input[from..].copy_from_slice(&sound[from..]);
			let (plain, leveled) = (capture(&input, 0.0), capture(&input, 0.125));
			let high = (0..len / 160 - 10)
				.map(|i| decibels(power(&leveled[160 * i..][..1600]), power(&plain[160 * i..][..1600])))
				.fold(0.0, f64::max);
			println!("suppressed {name} from {start}: {high:.2} dB");
			assert!(high < 0.5, "{name} from {start} s: {high} dB");
		}
	}
}

#[test]
fn echo_is_not_raised_again() {
	// Only the far end talks, then only the near end, in a room with a fan.
	let rate = 16000;
	let mut far = speech(1, rate, 20 * rate, 0.1);
	far[10 * rate..].fill(0.0);
	let echo = convolve(&far, &room(4, rate, 320, 0.2, 0.5));
	let mut near = speech(2, rate, 20 * rate, 0.03);
	near[..10 * rate].fill(0.0);
	let mic = mix(&[&echo, &near, &colored(4, 20 * rate, 0.97, 0.002)]);
	let stream = Stream::new(FrameRate::Khz16, Channels::Mono);
	let dsp = AudioProcessor::new(Config::render(stream).capture(stream)).unwrap();
	let whole = call_with(dsp, FrameRate::Khz16, &[&far], &[&mic], |_| 1);
	let canceled = call(FrameRate::Khz16, &[&far], &[&mic], |_| 1);
	let level = |x: &[f32], from: usize, to: usize| decibels(power(&x[from * rate..to * rate]), 1.0);
	for (from, to) in [(3, 6), (6, 10)] {
		let before = level(&canceled.output[0], from, to);
		let after = level(&whole.output[0], from, to);
		println!("echo {from}: {:.1} {before:.1} {after:.1}", level(&mic, from, to));
		assert!(after < before, "{after} dB after {before} dB");
	}
	let raised = level(&whole.output[0], 15, 20) - level(&near, 15, 20);
	println!("near: {raised:.1}");
	assert!(raised > 6.0, "{raised} dB");
}
