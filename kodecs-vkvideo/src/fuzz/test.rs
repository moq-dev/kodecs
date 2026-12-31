use super::*;

/// Every seed is accepted, so the fuzzer starts past the first checks.
#[test]
fn seeds_are_accepted() {
	for (index, seed) in seeds().iter().enumerate() {
		let (_, target) = TARGETS.iter().find(|(name, _)| *name == seed.target).unwrap();
		assert!(target(&seed.data), "seed {index} refused");
	}
}

/// Parameter sets cut short or with any one bit flipped never panic.
#[test]
fn damaged_parameter_sets_are_handled() {
	for seed in &seeds()[..2] {
		for len in (0..seed.data.len()).step_by(if cfg!(miri) { 31 } else { 1 }) {
			vkvideo(&seed.data[..len]);
		}
		for bit in (8..8 * seed.data.len()).step_by(if cfg!(miri) { 127 } else { 1 }) {
			let mut data = seed.data.clone();
			data[bit / 8] ^= 1 << (bit % 8);
			vkvideo(&data);
		}
	}
}

/// Replay the inputs committed under `fuzz/regressions/`, so a bug the fuzzer found stays fixed
/// on the stable toolchain, in the suite CI already runs.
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
		let entries = std::fs::read_dir(&dir).expect("could not read the regression directory");
		for entry in entries {
			let path = entry.expect("could not read the regression directory").path();
			let data = std::fs::read(&path).expect("could not read a regression input");
			target(&data);
		}
	}
}
