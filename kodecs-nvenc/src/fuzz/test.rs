use std::path::PathBuf;

use super::*;

fn seed(target: &str, name: &str) -> &'static [u8] {
	let target = TARGETS.iter().find(|known| known.name == target).expect("a target");
	let (_, data) = target.seeds.iter().find(|(known, _)| *known == name).expect("a seed");
	data
}

/// The scripts reach what they name: each returns the pictures counted here. Miri checks that these
/// leak nothing.
#[test]
fn seeds_return_their_pictures() {
	for (target, name, pictures) in [
		("nvdec_h264", "decode_during_drain", 0),
		("nvdec_h265", "decode_during_drain", 0),
		("nvdec_av1", "bind_before_repeat", 1),
		("nvdec_av1", "show_after_drain", 0),
		("nvdec_av1", "repeated_header", 1),
		("nvdec_h264", "reordered", 2),
		("nvdec_h264", "flushed", 3),
		("nvdec_h264", "resized", 3),
		("nvdec_h264", "fields", 1),
		("nvdec_h264", "cropped", 2),
		("nvdec_h264", "pooled", 2),
		("nvdec_h264", "refused", 1),
		("nvdec_av1", "shown_again", 3),
		("nvdec_av1", "spatial", 2),
		("nvdec_av1", "oversized", 1),
		("nvenc_session", "queued", 3),
		("nvenc_session", "bitrate", 2),
		("nvenc_session", "shared", 2),
		("nvenc_session", "uploaded", 1),
		("nvenc_session", "limited", 1),
		("nvenc_session", "av1", 2),
		("nvenc_session", "av1_pre_ada", 1),
	] {
		let body = TARGETS.iter().find(|known| known.name == target).unwrap().run;
		assert_eq!(body(seed(target, name)), pictures, "{target} {name}");
	}
}

/// Scripts that fail driver calls, which keeps what the driver may still use alive on purpose.
#[test]
fn leaks_seeds_whose_driver_fails() {
	for (target, name, pictures) in [
		("nvdec_h264", "unmapped", 2),
		("nvdec_h264", "unreconfigured", 2),
		("nvdec_h264", "ended", 1),
		("nvdec_av1", "uncopied", 1),
		("nvenc_session", "unread", 1),
		("nvenc_session", "unencoded", 1),
	] {
		let body = TARGETS.iter().find(|known| known.name == target).unwrap().run;
		assert_eq!(body(seed(target, name)), pictures, "{target} {name}");
	}
}

/// Replay every seed and the inputs committed under `fuzz/regressions/`, so a bug the fuzzer found
/// stays fixed on the stable toolchain, in the suite CI already runs.
#[test]
fn leaks_regressions() {
	let fuzz =
		PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR")).join("fuzz");
	// The published crate leaves the harness out.
	if !fuzz.try_exists().expect("could not check the fuzz directory") {
		return;
	}
	for target in TARGETS {
		for (_, data) in target.seeds {
			(target.run)(data);
		}
		let dir = fuzz.join("regressions").join(target.name);
		let entries = std::fs::read_dir(&dir).unwrap_or_else(|error| panic!("{}: {error}", dir.display()));
		let mut replayed = 0;
		for entry in entries {
			let path = entry.expect("could not read the regression directory").path();
			let data = std::fs::read(&path).expect("could not read a regression input");
			(target.run)(&data);
			replayed += 1;
		}
		assert_ne!(replayed, 0, "{} is empty", dir.display());
	}
}
