//! 4K color conversion and repack benchmarks.
//! Run with `just bench -- -p kodecs-yuv --bench convert_4k`.
#![forbid(unsafe_code)]

mod common;

use common::{ALL_CONVERT_OPS, ConvertCase, ConvertState, UHD, run_convert, setup_convert};
use swole::bench;

fn cases() -> impl Iterator<Item = ConvertCase> {
	ALL_CONVERT_OPS.into_iter().map(|op| ConvertCase("4k", UHD, op))
}

#[bench(args = cases(), setup = setup_convert, bytes = ConvertCase::bytes)]
fn convert(state: &mut ConvertState) -> u8 {
	run_convert(state)
}

fn main() {
	swole::main();
}
