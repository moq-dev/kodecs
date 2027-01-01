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

/// Framing keeps its promises over noise that is mostly start codes and headers.
#[test]
fn noise_is_framed_whole_or_refused() {
	let mut state = 1u32;
	for len in 0..if cfg!(miri) { 40 } else { 4_000 } {
		let data: Vec<u8> = (0..len % 200)
			.map(|_| {
				state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
				let byte = (state >> 24) as u8;
				if byte < 160 { 0 } else { byte % 4 }
			})
			.collect();
		for codec in [Codec::H264, Codec::H265] {
			framing(codec, &data, 4);
		}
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
