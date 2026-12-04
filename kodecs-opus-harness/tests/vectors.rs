//! kodecs-opus passes RFC 8251's test vectors under `opus_compare`, mono and stereo, and
//! decodes them bit for bit as C libopus 1.6.1 does. Like `vectors::compare`, this checks PCM
//! only, not the final range the vectors also carry.

use kodecs_opus_harness::{Diff, Implementation, Version, vectors};

#[test]
fn rfc8251() {
	// Our own directory, so concurrent runs of this test never share a decode's file.
	let scratch = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("vectors-{}", std::process::id()));
	std::fs::create_dir(&scratch).unwrap();
	let scratch = scratch.as_path();
	// opus_compare takes seconds a vector, so each vector runs on its own thread.
	let failures: Vec<String> = std::thread::scope(|scope| {
		let vectors: Vec<_> = (1..=vectors::COUNT)
			.map(|number| scope.spawn(move || check(number, scratch)))
			.collect();
		vectors.into_iter().flat_map(|vector| vector.join().unwrap()).collect()
	});
	std::fs::remove_dir(scratch).unwrap();
	assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn check(number: usize, scratch: &std::path::Path) -> Vec<String> {
	let mut failures = Vec::new();
	for channels in [1, 2] {
		let actual = vectors::decode(Implementation::KodecsOpus, number, channels).unwrap();
		let verdict = vectors::compare(number, channels, &vectors::to_i16(&actual), scratch, false);
		if !verdict.pass {
			failures.push(format!(
				"testvector{number:02} {channels}ch fails opus_compare: {verdict:?}"
			));
		}

		let expected = vectors::decode(Implementation::Libopus(Version::V1_6_1), number, channels).unwrap();
		let diff = Diff::new(&expected, &actual);
		if !diff.exact() {
			failures.push(format!(
				"testvector{number:02} {channels}ch differs from libopus 1.6.1: {diff}"
			));
		}
	}
	failures
}
