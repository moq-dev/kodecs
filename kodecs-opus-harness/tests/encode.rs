//! Differentially check every mono and stereo encoder setting against scalar C libopus 1.6.1.

use kodecs_opus_harness::stream::{SPECS, Spec};
use kodecs_opus_harness::{Implementation, Version};

const REFERENCE: Implementation = Implementation::Libopus(Version::V1_6_1);

#[test]
fn packets_match_libopus() {
	// Each setting is independent and encoding a stream is the expensive part of this suite.
	let failures: Vec<String> = std::thread::scope(|scope| {
		let checks = SPECS
			.iter()
			.filter(|spec| spec.encoder.channels <= 2)
			.map(|&spec| scope.spawn(move || check(spec)))
			.collect::<Vec<_>>();
		checks.into_iter().filter_map(|check| check.join().unwrap()).collect()
	});
	assert!(failures.is_empty(), "encodes differ:\n{}", failures.join("\n"));
}

fn check(spec: Spec) -> Option<String> {
	let pcm = spec.pcm();
	let expected = spec.encode_pcm(REFERENCE, &pcm).unwrap();
	let actual = spec.encode_pcm(Implementation::KodecsOpus, &pcm).unwrap();
	assert_eq!(actual.packets.len(), expected.packets.len(), "{spec}");
	let differs = |&index: &usize| {
		expected.packets[index] != actual.packets[index] || expected.final_ranges[index] != actual.final_ranges[index]
	};
	let index = (0..expected.packets.len()).find(differs)?;
	Some(format!(
		"{spec} kodecs-opus: packet {index} of {} differs",
		expected.packets.len()
	))
}
