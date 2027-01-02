//! Run with swole sim --report report.json -- -p kodecs-aac-harness --bench decode.
#![forbid(unsafe_code)]

use swole::bench;

#[path = "../web/lc.rs"]
mod lc;

#[bench(args = [true, false], setup = lc::setup)]
fn decode(input: &mut lc::Decode) -> f32 {
	lc::run(input)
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
		vec![
			"lc", "planar", "sbr", "ps20", "ps", "v1", "v20", "v2", "enc1", "enc2", "enc6",
		]
	} else {
		Vec::new()
	}
}

#[bench(args = wasm_cases(), items = work::iterations)]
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
