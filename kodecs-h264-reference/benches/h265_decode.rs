//! kodecs-h265's software decoder and FFmpeg's over the same conformance streams, on one thread:
//! `just bench -- -p kodecs-h264-reference --features h265-bench --bench h265_decode`, after
//! `just fetch inputs/h265-conformance.txt`. The feature keeps it out of Nightly's benchmarks, whose jobs lack those inputs.
//!
//! A call decodes a whole stream, access unit by access unit, and takes every picture.

use kodecs_h264_harness::Decoder as _;
use kodecs_h264_harness::conformance::h265_bitstream;
use kodecs_h264_reference::{ffmpeg::Ffmpeg, h265_decode::access_units};
use swole::bench;

/// 1920x1080 inter coding at low and high bitrates, intra pictures with PCM and transform skip at 4 CTU sizes, and small pictures.
const STREAMS: [&str; 6] = [
	"AMP_B_Samsung_7",
	"DBLK_C_SONY_3",
	"DELTAQP_C_SONY_3",
	"SAO_D_Samsung_5",
	"SDH_A_Orange_4",
	"WPP_A_ericsson_MAIN_2",
];

fn load(name: &str) -> Vec<Vec<u8>> {
	let sha256 = include_str!("../../inputs/h265-conformance.txt")
		.lines()
		.find_map(|line| {
			line.strip_prefix("h265-")?
				.strip_prefix(name)?
				.split_whitespace()
				.next()
		})
		.unwrap_or_else(|| panic!("no input is {name}"));
	let stream = h265_bitstream(sha256).unwrap_or_else(|err| panic!("reading {name}: {err}"));
	access_units(&stream).unwrap_or_else(|err| panic!("splitting {name}: {err}"))
}

/// Access units a call decodes.
fn units(name: &str) -> u64 {
	load(name).len() as u64
}

#[bench(args = STREAMS, setup = load, items = units)]
fn kodecs(units: &[Vec<u8>]) -> usize {
	let mut decoder = kodecs_h265::Decoder::new();
	let mut pictures = 0;
	for (id, unit) in units.iter().enumerate() {
		let unit = decoder.decode_access_unit(unit, id as u64).expect("decodes");
		assert_eq!(unit.lost, None);
		while decoder.next_picture().is_some() {
			pictures += 1;
		}
	}
	decoder.flush();
	while decoder.next_picture().is_some() {
		pictures += 1;
	}
	pictures
}

#[bench(args = STREAMS, setup = load, items = units)]
fn ffmpeg(units: &[Vec<u8>]) -> usize {
	let mut decoder = Ffmpeg::h265().expect("FFmpeg opens");
	let mut pictures = 0;
	for (id, unit) in units.iter().enumerate() {
		decoder.send(unit, id as u64).expect("decodes");
		while decoder.receive().expect("decodes").is_some() {
			pictures += 1;
		}
	}
	decoder.flush().expect("flushes");
	while decoder.receive().expect("decodes").is_some() {
		pictures += 1;
	}
	pictures
}

fn main() {
	// As in benches/decode.rs, a test run only checks that this builds.
	let runner = ["SWOLE_LIST", "SWOLE_BENCH"]
		.iter()
		.any(|var| std::env::var_os(var).is_some());
	if runner || std::env::args().any(|arg| arg == "--bench") {
		swole::main();
	}
}
