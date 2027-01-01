use super::*;

/// Every seed decodes pictures, so the fuzzer starts from valid streams.
#[test]
fn seeds_decode() {
	let seeds = seeds();
	assert_eq!(seeds.len(), 8);
	for (index, seed) in seeds.iter().enumerate() {
		// Four modes of the AVC stream, then of the HEVC one.
		let expected = if index < 4 { 4 } else { 5 };
		assert_eq!(stream(&seed.data), expected, "seed {index}");
	}
}

/// Replay the inputs committed under `fuzz/regressions/`, so a bug the fuzzer found stays
/// fixed on the stable toolchain, in the suite CI already runs.
#[test]
fn regressions() {
	let root = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"))
		.join("fuzz/regressions");

	for (name, target) in TARGETS {
		let dir = root.join(name);
		// Skip only a missing directory, so an unreadable one fails instead of passing empty.
		if !dir.try_exists().expect("could not check the regression directory") {
			continue;
		}
		for entry in std::fs::read_dir(&dir).expect("could not read the regression directory") {
			let path = entry.expect("could not read the regression directory").path();
			let data = std::fs::read(&path).expect("could not read a regression input");
			target(&data);
		}
	}
}
