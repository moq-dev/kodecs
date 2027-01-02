//! 1080p multi-format and aspect-asymmetric scaling benchmarks.
//! Run with `just bench -- -p kodecs-yuv --bench scale_hd`.
#![forbid(unsafe_code)]

mod common;

use common::{FHD, HD, ScaleCase, ScaleKind, ScaleState, run_scale_case, setup_scale_case};
use kodecs_yuv::{Filter, Size};
use swole::bench;

fn scale_cases() -> [ScaleCase; 7] {
	let wide_1080 = Size {
		width: 320,
		height: 1080,
	};
	let asym_720 = Size {
		width: 320,
		height: 720,
	};
	[
		ScaleCase(
			"1080p-to-720p-nv12-CatmullRom",
			FHD,
			HD,
			ScaleKind::Nv12,
			Filter::CatmullRom,
		),
		ScaleCase(
			"1080p-to-720p-nv12-Lanczos3",
			FHD,
			HD,
			ScaleKind::Nv12,
			Filter::Lanczos3,
		),
		ScaleCase(
			"1080p-to-720p-i420-CatmullRom",
			FHD,
			HD,
			ScaleKind::I420,
			Filter::CatmullRom,
		),
		ScaleCase(
			"1080p-to-720p-rgba-CatmullRom",
			FHD,
			HD,
			ScaleKind::Rgba,
			Filter::CatmullRom,
		),
		ScaleCase(
			"1080p-to-720p-rgb24-CatmullRom",
			FHD,
			HD,
			ScaleKind::Rgb24,
			Filter::CatmullRom,
		),
		ScaleCase(
			"1080p-to-320x1080-nv12-CatmullRom",
			FHD,
			wide_1080,
			ScaleKind::Nv12,
			Filter::CatmullRom,
		),
		ScaleCase(
			"1080p-to-320x720-nv12-CatmullRom",
			FHD,
			asym_720,
			ScaleKind::Nv12,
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
