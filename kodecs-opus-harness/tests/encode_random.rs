//! Differential checks of random encoder settings and inputs against C libopus 1.6.1.

use kodecs_opus_harness::stream::{Mode, Source, Spec};
use kodecs_opus_harness::{Application, Encode, EncoderConfig, Implementation, Signal, Version};

/// Random rates, frame sizes, bitrates, tunings, packet buffers, gains, and resets encode into
/// the same packets with the same final ranges on kodecs-opus, or fail alike. They
/// reach what moq-audio's settings rarely do: mode and bandwidth switches with their redundant
/// frames, every frame duration, packets too small for a frame, and silent, clipping, and
/// non-finite input.
fn check_cases(cases: std::ops::Range<usize>) {
	let mut rng = 0x9e37_79b9_7f4a_7c15u64;
	let mut next = move || {
		rng ^= rng << 13;
		rng ^= rng >> 7;
		rng ^= rng << 17;
		rng
	};
	let mut failures = Vec::new();
	// Replay earlier draws, including every frame's roll, so each case keeps its original inputs.
	for case in 0..cases.end {
		let sample_rate = [8_000, 12_000, 16_000, 24_000, 48_000][next() as usize % 5];
		let channels = 1 + (next() % 2) as u8;
		let config = EncoderConfig {
			sample_rate,
			channels,
			application: [Application::Voip, Application::Audio][next() as usize % 2],
			signal: [Signal::Auto, Signal::Voice, Signal::Music][next() as usize % 3],
			dtx: next().is_multiple_of(2),
			bitrate: [
				500, 6_000, 10_000, 16_000, 24_000, 32_000, 48_000, 64_000, 128_000, 300_000,
			][next() as usize % 10],
		};
		// 2.5, 5, 10, 20, 40, 60, 80, 100, or 120 ms.
		let frame = [1, 2, 4, 8, 16, 24, 32, 40, 48][next() as usize % 9] * sample_rate as usize / 400;
		let spec = Spec {
			name: "random",
			encoder: config,
			frame,
			source: [Source::Speech, Source::Music][next() as usize % 2],
			seconds: 2,
			mode: Mode::Celt,
		};
		let frames = sample_rate as usize * spec.seconds / frame;
		let rolls: Vec<_> = (0..frames).map(|_| next()).collect();
		if cases.contains(&case)
			&& let Some(failure) = check(case, &spec, &rolls)
		{
			failures.push(failure);
		}
	}
	assert!(failures.is_empty(), "encodes differ:\n{}", failures.join("\n"));
}

// Let the test runner schedule the encodes within its worker budget.
mod random_settings_match_libopus {
	macro_rules! shard {
		($name:ident, $cases:expr) => {
			#[test]
			fn $name() {
				super::check_cases($cases);
			}
		};
	}

	shard!(cases_000_009, 0..10);
	shard!(cases_010_019, 10..20);
	shard!(cases_020_029, 20..30);
	shard!(cases_030_039, 30..40);
	shard!(cases_040_049, 40..50);
	shard!(cases_050_059, 50..60);
	shard!(cases_060_069, 60..70);
	shard!(cases_070_079, 70..80);
	shard!(cases_080_089, 80..90);
	shard!(cases_090_099, 90..100);
	shard!(cases_100_109, 100..110);
	shard!(cases_110_119, 110..120);
}

fn check(case: usize, spec: &Spec, rolls: &[u64]) -> Option<String> {
	let config = spec.encoder;
	let frame = spec.frame;
	let mut reference = Implementation::Libopus(Version::V1_6_1)
		.libopus()
		.unwrap()
		.encoder(&config)
		.unwrap();
	let mut ours = Implementation::KodecsOpus.encoder(&config).unwrap();
	let channels = usize::from(config.channels);

	let mut pcm = spec.pcm();
	let frames = pcm.chunks_exact_mut(frame * channels);
	assert_eq!(rolls.len(), frames.len());
	for (index, (input, &roll)) in frames.zip(rolls).enumerate() {
		match roll % 32 {
			0 => input.fill(0.0),
			1 => input.iter_mut().for_each(|x| *x *= 1e-6),
			2 => input.iter_mut().for_each(|x| *x *= 8.0),
			3 => input[0] = f32::NAN,
			_ => {}
		}
		if roll >> 8 & 31 == 0 {
			reference.reset().unwrap();
			ours.reset().unwrap();
		}
		let room = match roll >> 16 & 15 {
			0 => 1 + (roll >> 24) as usize % 4,
			1 => 5 + (roll >> 24) as usize % 60,
			_ => 1275 * 6,
		};
		let (mut expected, mut actual) = (vec![0; room], vec![0; room]);
		// 1.6.1 forces mono after a delayed stereo-to-mono switch. Undo the latch so this
		// suite checks the common packet behavior, while encode_mono_latch covers the difference.
		reference.unforce_channels().unwrap();
		let e = reference.encode(input, &mut expected);
		let a = ours.encode(input, &mut actual);
		let same = match (e, a) {
			(Ok(e), Ok(a)) => expected[..e] == actual[..a] && reference.final_range() == ours.final_range(),
			(e, a) => e == a,
		};
		if !same {
			let label = format!("case {case}: {config:?}, {frame} samples, {:?}", spec.source);
			return Some(format!(
				"{label}: packet {index} with {room} bytes: {e:?} {:02x?} vs {a:?} {:02x?}",
				&expected[..e.unwrap_or(0).min(16)],
				&actual[..a.unwrap_or(0).min(16)],
			));
		}
	}
	None
}
