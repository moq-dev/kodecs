//! 4K multi-format scaling benchmarks.
//! Run with `just bench -- -p kodecs-yuv --bench scale_4k`.
#![forbid(unsafe_code)]

mod common;

use common::{FHD, ScaleCase, ScaleKind, ScaleState, UHD, run_scale_case, setup_scale_case};
use kodecs_yuv::Filter;
use swole::bench;

fn scale_cases() -> [ScaleCase; 4] {
	[
		ScaleCase("4k-to-1080p-nv12-Bilinear", UHD, FHD, ScaleKind::Nv12, Filter::Bilinear),
		ScaleCase(
			"4k-to-1080p-nv12-CatmullRom",
			UHD,
			FHD,
			ScaleKind::Nv12,
			Filter::CatmullRom,
		),
		ScaleCase("4k-to-1080p-nv12-Lanczos3", UHD, FHD, ScaleKind::Nv12, Filter::Lanczos3),
		ScaleCase(
			"4k-to-1080p-i420-CatmullRom",
			UHD,
			FHD,
			ScaleKind::I420,
			Filter::CatmullRom,
		),
	]
}

#[bench(args = scale_cases(), setup = setup_scale_case, bytes = ScaleCase::bytes)]
fn scale_matrix(state: &mut ScaleState) -> u8 {
	run_scale_case(state)
}

fn main() {
	swole::main();
}
