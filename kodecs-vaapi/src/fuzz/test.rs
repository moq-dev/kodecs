use super::*;

/// The streams Miri decodes, one per codec, as all nine take it minutes. Between them and the
/// crate's other tests they reach every unsafe call the nine do; what they miss is safe reference
/// bookkeeping, which the DPB models check.
const MIRI_STREAMS: [&str; 2] = [
	"kodecs-h264/tests/data/main_64x64_yellow_5f.h264",
	"kodecs-h265/tests/data/main_200x130_wpp_slices_5f.h265",
];

/// Picture-aligned seeds reach the DPB and the driver. Whole-stream seeds also
/// exercise rejection of multiple pictures in a single access unit.
#[test]
fn seeds_respect_access_unit_boundaries() {
	// The published crate is built outside the workspace, with no sibling test data to read.
	let workspace =
		std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"))
			.join("..");
	if !workspace
		.join("kodecs-h264/tests/data")
		.try_exists()
		.expect("could not check the test data")
	{
		return;
	}
	let seeds = seeds();
	assert_eq!(seeds.len(), STREAMS.len() * MODES.len());
	let mut decoded_streams = 0;
	for (seed, &(target, path, pictures)) in seeds.chunks(MODES.len()).zip(STREAMS) {
		if cfg!(miri) && !MIRI_STREAMS.contains(&path) {
			continue;
		}
		decoded_streams += 1;
		let codec = match target {
			"vaapi_h264" => Codec::H264,
			"vaapi_h265" => Codec::H265,
			target => panic!("{path} names unknown target {target}"),
		};
		for (seed, mode) in seed.iter().zip(MODES) {
			assert_eq!(seed.target, target);
			let decoded = run(codec, &seed.data).expect("a seed holds a mode byte");
			// Fed a NAL unit at a time, each slice of a picture of several starts a picture of its own.
			match Mode::new(mode).split {
				Split::Units => assert!(decoded >= pictures, "{path} in mode {mode:#04x}: {decoded} pictures"),
				Split::Whole => assert_eq!(decoded, usize::from(pictures == 1), "{path} in mode {mode:#04x}"),
				Split::Pictures => assert_eq!(decoded, pictures, "{path} in mode {mode:#04x}"),
			}
		}
	}
	// A renamed stream would otherwise drop out of Miri's run unseen.
	assert_eq!(
		decoded_streams,
		if cfg!(miri) { MIRI_STREAMS.len() } else { STREAMS.len() }
	);
}

/// Replay the inputs committed under `fuzz/regressions/`, so a bug the fuzzer found stays
/// fixed on the stable toolchain, in the suite CI already runs.
#[test]
fn regressions() {
	let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"))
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
