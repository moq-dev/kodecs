//! kodecs-opus encodes moq-audio's settings into the same packets as C libopus 1.6.1.

use kodecs_opus_harness::stream::SPECS;
use kodecs_opus_harness::{Implementation, Version};

#[test]
fn packets_match_libopus() {
	let mut failures = Vec::new();
	// moq-audio encodes only mono and stereo.
	for spec in SPECS.iter().filter(|spec| spec.encoder.channels <= 2) {
		let expected = spec.encode(Implementation::Libopus(Version::V1_6_1)).unwrap();
		let actual = spec.encode(Implementation::KodecsOpus).unwrap();
		if let Some(index) = (0..expected.packets.len()).find(|&i| expected.packets[i] != actual.packets[i]) {
			failures.push(format!("{spec}: packet {index} of {} differs", expected.packets.len()));
		}
	}
	assert!(failures.is_empty(), "encodes differ:\n{}", failures.join("\n"));
}
