//! The h265_differential fuzz target over its checked-in corpus: kodecs-h265's test streams,
//! linked as `fuzz/seeds/h265_differential`, and each input the fuzzer found failing, under
//! `fuzz/regressions/h265_differential/`.

use std::path::PathBuf;

use kodecs_h264_reference::h265::differential;
use kodecs_h265::{Parser, Units};

const MAX_BYTES: usize = 1 << 24;

/// The independent slice segments of a valid stream.
fn independent_segments(stream: &[u8]) -> usize {
	let mut parser = Parser::new(MAX_BYTES);
	let mut units = Units::new(stream);
	let mut segments = 0;
	while let Some(nalu) = units.next(MAX_BYTES).unwrap() {
		match nalu.kind() {
			32 => {
				parser.parse_vps(&nalu).unwrap();
			}
			33 => {
				parser.parse_sps(&nalu).unwrap();
			}
			34 => {
				parser.parse_pps(&nalu).unwrap();
			}
			_ if nalu.is_slice() => {
				let slice = parser.parse_slice(&nalu).unwrap();
				segments += usize::from(!slice.dependent_slice_segment_flag);
			}
			_ => {}
		}
	}
	segments
}

#[test]
fn corpus() {
	let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR"));
	let mut seeds = 0;
	for dir in ["fuzz/seeds/h265_differential", "fuzz/regressions/h265_differential"] {
		let dir = root.join(dir);
		// Skip only a missing directory, so an unreadable one fails instead of passing empty.
		if !dir.try_exists().expect("checking the corpus directory") {
			continue;
		}
		let is_seeds = dir.ends_with("seeds/h265_differential");
		for entry in std::fs::read_dir(&dir).expect("reading the corpus directory") {
			let path = entry.expect("reading the corpus directory").path();
			let data = std::fs::read(&path).expect("reading a corpus input");
			let compared = differential(&data);
			// FFmpeg reads every valid stream cleanly, so the target compares each segment.
			if is_seeds {
				assert_eq!(compared, independent_segments(&data), "{}", path.display());
				seeds += 1;
			}
		}
	}
	assert!(seeds > 0, "the corpus holds kodecs-h265's streams");
}
