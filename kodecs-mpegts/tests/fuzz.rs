//! Replays the fuzz targets' seeds and regressions on the stable toolchain, in the suite CI
//! already runs. A counting allocator needs the whole binary, hence a test of its own.

mod counting;

use kodecs_mpegts::fuzz::{TARGETS, seeds};

/// Every seed gets past its target's framing, so the fuzzer starts from input that reaches it.
#[test]
fn seeds_are_accepted() {
	for (index, seed) in seeds().iter().enumerate() {
		let (_, target) = TARGETS
			.iter()
			.find(|(name, _)| *name == seed.target)
			.unwrap_or_else(|| panic!("seed {index} names unknown target {}", seed.target));
		assert!(target(&seed.data), "{} refused seed {index}", seed.target);
	}
}

/// Replay the inputs committed under `fuzz/regressions/`, so a bug the fuzzer found stays fixed.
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
			println!("replaying {}", path.display());
			target(&std::fs::read(&path).expect("could not read a regression input"));
		}
	}
}
