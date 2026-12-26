//! Match scalar C libopus 1.6.1 bit for bit on every RFC 8251 vector, mono and stereo.
//! Check both decoders against the final ranges recorded in the vector.

use kodecs_opus_harness::{Diff, Implementation, Version, vectors};

#[test]
fn rfc8251() {
	let failures: Vec<String> = std::thread::scope(|scope| {
		let vectors: Vec<_> = (1..=vectors::COUNT)
			.map(|number| scope.spawn(move || check(number)))
			.collect();
		vectors.into_iter().flat_map(|vector| vector.join().unwrap()).collect()
	});
	assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn check(number: usize) -> Vec<String> {
	let mut failures = Vec::new();
	for channels in [1, 2] {
		let expected = vectors::decode(Implementation::Libopus(Version::V1_6_1), number, channels).unwrap();
		// The reference itself checks the vector's ranges, so a misread `.bit` file fails here.
		if !expected.range_mismatches.is_empty() {
			failures.push(format!(
				"testvector{number:02} {channels}ch: libopus 1.6.1's final range differs at packets {:?}",
				expected.range_mismatches
			));
		}
		let actual = vectors::decode(Implementation::KodecsOpus, number, channels).unwrap();
		if !actual.range_mismatches.is_empty() {
			failures.push(format!(
				"testvector{number:02} {channels}ch kodecs-opus: final range differs at packets {:?}",
				actual.range_mismatches
			));
		}
		let diff = Diff::new(&expected.pcm, &actual.pcm);
		if !diff.exact() {
			failures.push(format!(
				"testvector{number:02} {channels}ch kodecs-opus strays from libopus 1.6.1: {diff}"
			));
			// Only a difference that survives rounding can affect opus_compare's verdict.
			let pcm = vectors::to_i16(&actual.pcm);
			if pcm != vectors::to_i16(&expected.pcm) {
				let scratch = tempfile::tempdir().unwrap();
				let verdict = vectors::compare(number, channels, &pcm, scratch.path(), false);
				if !verdict.pass {
					failures.push(format!(
						"testvector{number:02} {channels}ch kodecs-opus fails opus_compare: {verdict:?}"
					));
				}
			}
		}
	}
	failures
}
