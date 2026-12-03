//! The SIMD libopus builds the benchmarks time decode every stream as the scalar 1.6.1
//! reference does, within SIMD's rounding, so a miscompiled build fails here rather than
//! timing garbage.

use kodecs_opus_harness::stream::SPECS;
use kodecs_opus_harness::{Diff, Implementation, Pattern, Shipped, Version, decode};

#[test]
fn decodes_match_reference() {
	let mut failures = Vec::new();
	for release in [Shipped::V1_5_2, Shipped::V1_6_1] {
		for spec in SPECS {
			let stream = spec.reference();
			let channels = stream.mapping.table.len();
			let config = stream.decoder(0);
			let mut reference = Implementation::Libopus(Version::V1_6_1).decoder(&config).unwrap();
			let mut shipped = Implementation::Shipped(release).decoder(&config).unwrap();
			let expected = decode(reference.as_mut(), channels, &stream.packets, Pattern::Clean).unwrap();
			let actual = decode(shipped.as_mut(), channels, &stream.packets, Pattern::Clean).unwrap();
			let diff = Diff::new(&expected, &actual);
			if diff.snr < 60.0 {
				failures.push(format!("{release} {spec}: {diff}"));
			}
		}
	}
	assert!(
		failures.is_empty(),
		"decodes stray from the reference:\n{}",
		failures.join("\n")
	);
}
