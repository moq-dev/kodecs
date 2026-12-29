//! Run with swole sim --report report.json -- -p kodecs-aac-harness --bench decode.
#![forbid(unsafe_code)]

use kodecs_aac::{AdtsConfig, AdtsDecoder, parse_adts};
use swole::bench;

const ADTS: &[u8] = include_bytes!("../../kodecs-aac/tests/data/tones.aac");

struct Input {
	decoder: AdtsDecoder,
	samples: [f32; 2048],
	planar: bool,
}

fn setup(planar: bool) -> Input {
	Input {
		decoder: AdtsDecoder::new(AdtsConfig::parse(ADTS).unwrap()),
		samples: [0.0; 2048],
		planar,
	}
}

#[bench(args = [true, false], setup = setup)]
fn decode(input: &mut Input) -> f32 {
	let mut data = ADTS;
	while !data.is_empty() {
		let frame = usize::from(parse_adts(data).unwrap().frame_bytes);
		let (packet, rest) = data.split_at(frame);
		if input.planar {
			let (l, r) = input.samples.split_at_mut(1024);
			input.decoder.decode_planar(packet, &mut [l, r]).unwrap();
		} else {
			input.decoder.decode_interleaved(packet, &mut input.samples).unwrap();
		}
		data = rest;
	}
	input.samples[0]
}

fn main() {
	swole::main();
}

#[path = "../web/work.rs"]
mod work;
use work::Work;

#[bench(args = [0, 20, 34], setup = Work::new)]
fn he_decode(work: &mut Work) -> f32 {
	work.decode()
}

#[bench(args = [34], setup = Work::new)]
fn envelope_and_hf(work: &mut Work) {
	work.sbr();
}

#[bench(args = [20, 34], setup = Work::new)]
fn ps_filters(work: &mut Work) {
	work.ps();
}

// The WebAssembly run includes Node startup and module compilation once
// per batch. No JS clock or per-frame host call enters the measurement.
fn wasm_cases() -> Vec<&'static str> {
	if std::env::var_os("AAC_WASM_BENCH").is_some() {
		vec!["sbr", "ps", "v1", "v2"]
	} else {
		Vec::new()
	}
}

#[bench(args = wasm_cases(), items = |_| 1024)]
fn wasm(stage: &str) {
	let root = std::path::PathBuf::from(std::env::var_os("AAC_WASM_BENCH").unwrap());
	let status = std::process::Command::new("node")
		.arg("-e")
		.arg(include_str!("../web/run.cjs"))
		.arg(root.join(format!("{stage}.wasm")))
		.status()
		.unwrap();
	assert!(status.success());
}
