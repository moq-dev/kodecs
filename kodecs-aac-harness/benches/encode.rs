//! Run with swole bench -- -p kodecs-aac-harness --bench encode.
#![forbid(unsafe_code)]

use kodecs_aac_harness::fixtures;
use swole::bench;

#[path = "../web/encode.rs"]
mod encode;

#[bench(args = [1, 2, 6], setup = encode::setup)]
fn encode(input: &mut encode::Encode) -> usize {
	encode::run(input)
}

fn main() {
	swole::main();
}
