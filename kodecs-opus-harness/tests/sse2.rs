//! Check the SSE2 path even on AVX2 CPUs, in a process of its own, as the choice is process-wide. Only a build with
//! `--cfg mir2rs_test_sets`, which `just test` makes for this binary, can force it.

#![cfg(mir2rs_test_sets)]

use kodecs_opus::internals::allow_avx2;
use kodecs_opus_harness::stream::{SPECS, Spec};
use kodecs_opus_harness::{Implementation, Pattern, Version, decode};

const REFERENCE: Implementation = Implementation::Libopus(Version::V1_6_1);

#[test]
#[cfg_attr(not(target_arch = "x86_64"), ignore = "requires x86-64, where the SSE2 path exists")]
fn sse2_matches_libopus() {
	assert!(!allow_avx2(false), "the runtime still runs AVX2");
	std::thread::scope(|scope| {
		for spec in SPECS {
			scope.spawn(move || check(spec));
		}
	});
}

fn check(spec: &Spec) {
	let pcm = spec.pcm();
	let expected = spec.encode_pcm(REFERENCE, &pcm).unwrap();
	// Only libopus encodes surround.
	if spec.encoder.channels <= 2 {
		let actual = spec.encode_pcm(Implementation::KodecsOpus, &pcm).unwrap();
		assert!(actual.packets == expected.packets, "{spec}: the packets differ");
		assert_eq!(actual.final_ranges, expected.final_ranges, "{spec}");
	}

	let config = expected.decoder(0);
	let bits = |implementation: Implementation| -> Vec<u32> {
		let mut decoder = implementation.decoder(&config).unwrap();
		let pcm = decode(&mut *decoder, &config, &expected.packets, Pattern::Single).unwrap();
		pcm.into_iter().map(f32::to_bits).collect()
	};
	assert!(
		bits(Implementation::KodecsOpus) == bits(REFERENCE),
		"{spec}: the samples differ"
	);
}
