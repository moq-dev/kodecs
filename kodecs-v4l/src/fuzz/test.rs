use super::*;

/// Every seed is accepted, so the fuzzer starts past the refusals.
#[test]
fn seeds_are_accepted() {
	for (index, seed) in seeds().iter().enumerate() {
		match seed.target {
			"v4l_driver" => assert!(v4l_driver(&seed.data), "seed {index} refused"),
			target => panic!("seed {index} names unknown target {target}"),
		}
	}
}

/// Damages each seed at a few places, over and over, so the suite meets hostile answers
/// without the fuzzer.
#[test]
fn damaged_seeds_break_no_check() {
	let rounds = if cfg!(miri) { 4 } else { 5_000 };
	let mut random = 0x9e37_79b9_7f4a_7c15_u64;
	let mut next = |below: usize| {
		// xorshift64
		random ^= random << 13;
		random ^= random >> 7;
		random ^= random << 17;
		(random >> 32) as usize % below
	};
	let mut accepted = 0;
	for seed in seeds() {
		for _ in 0..rounds {
			let mut data = seed.data.clone();
			for _ in 0..=next(4) {
				let at = 1 + next(data.len() - 1);
				match next(3) {
					0 => data[at] = next(256) as u8,
					1 => data[at] = 0xff,
					_ => data.insert(at, next(256) as u8),
				}
			}
			data.extend((0..next(64)).map(|_| next(8) as u8));
			accepted += usize::from(v4l_driver(&data));
		}
	}
	assert!(accepted > 0);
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
