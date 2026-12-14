//! Every checked implementation encodes moq-audio's settings as C libopus 1.6.1 does by its
//! oracle: exact implementations into the same packets, with the same final ranges; close ones
//! into packets C libopus decodes with the encoder's final ranges, at the reference's size and
//! close to its decoded output.

use kodecs_opus_harness::stream::{SPECS, Spec, Stream};
use kodecs_opus_harness::{Diff, Implementation, Oracle, Pattern, Version, decode};

const REFERENCE: Implementation = Implementation::Libopus(Version::V1_6_1);

#[test]
fn packets_match_libopus() {
	let mut failures = Vec::new();
	// moq-audio encodes only mono and stereo.
	for spec in SPECS.iter().filter(|spec| spec.encoder.channels <= 2) {
		let expected = spec.encode(REFERENCE).unwrap();
		for &implementation in Implementation::CHECKED {
			let actual = spec.encode(implementation).unwrap();
			match implementation.oracle() {
				Oracle::Exact => {
					let differs = |&i: &usize| {
						expected.packets[i] != actual.packets[i] || expected.final_ranges[i] != actual.final_ranges[i]
					};
					if let Some(index) = (0..expected.packets.len()).find(differs) {
						failures.push(format!(
							"{spec} {implementation}: packet {index} of {} differs",
							expected.packets.len()
						));
					}
				}
				Oracle::Close => close(spec, implementation, &expected, &actual, &mut failures),
			}
		}
	}
	assert!(failures.is_empty(), "encodes differ:\n{}", failures.join("\n"));
}

/// The close check's decode bound rejects a degraded encode: C libopus's SIMD build, encoding
/// its input with white noise 30 dB below it as a kernel that lost precision might, decodes
/// below [`Oracle::MIN_ENCODE_SNR`] against every baseline its real encodes pass.
#[cfg(libopus_simd)]
#[test]
fn close_rejects_degraded_encodes() {
	let simd = Implementation::LibopusSimd(Version::V1_6_1);
	let mut passed = Vec::new();
	for spec in SPECS.iter().filter(|spec| spec.encoder.channels <= 2) {
		let degraded = encode_noisy(spec, simd, 30.0);
		let expected = spec.encode(REFERENCE).unwrap();
		for (baseline, stream) in baselines(spec, simd, &expected) {
			if far(&degraded, &stream).is_none() {
				passed.push(format!("{spec} degraded {simd} passes against {baseline}"));
			}
		}
	}
	assert!(passed.is_empty(), "degraded encodes pass:\n{}", passed.join("\n"));
}

/// Check `actual`, encoded by a close `implementation`, against its [`baselines`].
fn close(spec: &Spec, implementation: Implementation, expected: &Stream, actual: &Stream, failures: &mut Vec<String>) {
	let label = format!("{spec} {implementation}");
	let config = actual.decoder(0);
	let channels = config.mapping.table.len();

	// Every packet decodes in C libopus, to the frame encoded, with the encoder's final range.
	let mut reference = REFERENCE.decoder(&config).unwrap();
	let mut pcm = vec![0.0; kodecs_opus_harness::MAX_FRAME * channels];
	let frame = spec.frame * config.sample_rate as usize / spec.encoder.sample_rate as usize;
	for (index, (packet, &range)) in actual.packets.iter().zip(&actual.final_ranges).enumerate() {
		match reference.decode(packet, &mut pcm) {
			Ok(samples) if samples == frame => {}
			result => {
				failures.push(format!("{label}: C libopus decodes packet {index} as {result:?}"));
				return;
			}
		}
		let decoded = reference.final_range().unwrap();
		if decoded != range {
			failures.push(format!(
				"{label}: packet {index} final range {range:#x}, C libopus decodes {decoded:#x}"
			));
			return;
		}
	}

	let size = |stream: &Stream| stream.packets.iter().map(Vec::len).sum::<usize>() as f64;
	for (baseline, stream) in baselines(spec, implementation, expected) {
		let ratio = size(actual) / size(&stream) - 1.0;
		if ratio.abs() > Oracle::MAX_SIZE_RATIO {
			failures.push(format!("{label}: {:+.2}% the size of {baseline}'s", ratio * 100.0));
		}
		if let Some(diff) = far(actual, &stream) {
			failures.push(format!("{label}: decodes far from {baseline}'s: {diff}"));
		}
	}
}

/// The encodes a close `implementation`'s are compared against, given the reference's
/// `expected`: [`scalar`]'s, and C libopus's own SIMD encode when `implementation` is another.
fn baselines(spec: &Spec, implementation: Implementation, expected: &Stream) -> Vec<(Implementation, Stream)> {
	let scalar = scalar(spec, implementation);
	let stream = if scalar == REFERENCE {
		expected.clone()
	} else {
		spec.encode(scalar).unwrap()
	};
	#[cfg_attr(not(libopus_simd), expect(unused_mut, reason = "only C libopus with SIMD adds one"))]
	let mut baselines = vec![(scalar, stream)];
	#[cfg(libopus_simd)]
	{
		let simd = Implementation::LibopusSimd(Version::V1_6_1);
		if implementation != simd {
			baselines.push((simd, spec.encode(simd).unwrap()));
		}
	}
	baselines
}

/// The scalar C build rounding as a close `implementation` does outside SIMD kernels, whose
/// encodes of `spec` it is compared against.
///
/// That is the reference, except for C libopus's SIMD SILK and hybrid encodes where
/// [`Implementation::LibopusContracted`] exists: their fused multiply-adds move SILK's discrete
/// analysis decisions, and so the decoded waveform, as far as a degraded encode would.
#[cfg_attr(
	not(libopus_contracted),
	expect(unused_variables, reason = "only contraction picks another")
)]
fn scalar(spec: &Spec, implementation: Implementation) -> Implementation {
	#[cfg(libopus_contracted)]
	if implementation == Implementation::LibopusSimd(Version::V1_6_1)
		&& spec.mode != kodecs_opus_harness::stream::Mode::Celt
	{
		return Implementation::LibopusContracted(Version::V1_6_1);
	}
	REFERENCE
}

/// How `actual` decodes against `baseline` when below [`Oracle::MIN_ENCODE_SNR`].
fn far(actual: &Stream, baseline: &Stream) -> Option<Diff> {
	let config = actual.decoder(0);
	let decoded = |stream: &Stream| {
		let mut decoder = REFERENCE.decoder(&config).unwrap();
		decode(decoder.as_mut(), &config, &stream.packets, Pattern::Clean).unwrap()
	};
	let diff = Diff::new(&decoded(baseline), &decoded(actual));
	(diff.snr < Oracle::MIN_ENCODE_SNR).then_some(diff)
}

/// `spec` encoded by `implementation` from its input plus white noise `snr` dB below it.
#[cfg(libopus_simd)]
fn encode_noisy(spec: &Spec, implementation: Implementation, snr: f64) -> Stream {
	let mut pcm = spec.pcm();
	let power = pcm.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / pcm.len() as f64;
	// Uniform noise on [-a, a) has power a²/3.
	let amplitude = (3.0 * power / 10f64.powf(snr / 10.0)).sqrt() as f32;
	let mut state = 0x9e37_79b9u32;
	for sample in &mut pcm {
		// xorshift32
		state ^= state << 13;
		state ^= state >> 17;
		state ^= state << 5;
		*sample += amplitude * ((state >> 8) as f32 / (1 << 23) as f32 - 1.0);
	}
	spec.encode_pcm(implementation, &pcm).unwrap()
}
