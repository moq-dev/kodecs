use super::*;

/// The seeds reach what they name: each transfers the frames counted here.
#[test]
fn seeds_transfer_their_frames() {
	let expected = [
		("playback", 10),
		("capture", 10),
		("enumerate", 3),
		("states", 0),
		("underrun", 43),
		("null", 0),
		("layout", 0),
	];
	assert_eq!(SEEDS.len(), expected.len());
	for (&(name, data), (known, frames)) in SEEDS.iter().zip(expected) {
		assert_eq!(name, known);
		assert_eq!(alsa_pcm(data), frames, "{name}");
	}
}

/// Every short script of a generator, faults included, so stable and Miri explore a little too.
#[test]
fn random_scripts() {
	let mut state = 0x9e37_79b9_7f4a_7c15_u64;
	let mut frames = 0;
	for _ in 0..if cfg!(miri) { 40 } else { 20_000 } {
		let script: [u8; 48] = std::array::from_fn(|_| {
			state ^= state << 13;
			state ^= state >> 7;
			state ^= state << 17;
			(state >> 32) as u8
		});
		frames += alsa_pcm(&script);
	}
	assert!(frames > 0, "no script transferred anything");
}

/// Replay the inputs committed under `fuzz/regressions/`, so a bug the fuzzer found stays fixed on
/// the stable toolchain, in the suite CI already runs.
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
