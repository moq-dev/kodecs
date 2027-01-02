//! Steep thumbnail and Q26 reduction benchmarks (including #1033 sizes).
//! Run with `just bench -- -p kodecs-yuv --bench thumbnails`.
#![forbid(unsafe_code)]

mod common;

use std::fmt;

use common::{FHD, Input, UHD, nv12_scale_bytes, run_nv12, setup_nv12};
use kodecs_yuv::{Filter, Size};
use swole::bench;

#[derive(Clone, Copy)]
struct Thumbnail(&'static str, Size, Size, Filter);

impl fmt::Display for Thumbnail {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}-{:?}", self.0, self.3)
	}
}

fn thumbnails() -> [Thumbnail; 8] {
	let s180 = Size {
		width: 320,
		height: 180,
	};
	let s90 = Size { width: 160, height: 90 };
	let s36 = Size { width: 64, height: 36 };
	[
		Thumbnail("4k-to-180p", UHD, s180, Filter::Bilinear),
		Thumbnail("4k-to-180p", UHD, s180, Filter::CatmullRom),
		Thumbnail("4k-to-180p", UHD, s180, Filter::Mitchell),
		Thumbnail("4k-to-180p", UHD, s180, Filter::Lanczos3),
		Thumbnail("4k-to-90p", UHD, s90, Filter::CatmullRom),
		Thumbnail("4k-to-90p", UHD, s90, Filter::Lanczos3),
		Thumbnail("1080p-to-36p", FHD, s36, Filter::CatmullRom),
		Thumbnail("1080p-to-36p", FHD, s36, Filter::Lanczos3),
	]
}

fn setup_thumbnail(Thumbnail(_, src, dst, filter): Thumbnail) -> Input {
	setup_nv12(src, dst, filter)
}

#[bench(args = thumbnails(), setup = setup_thumbnail, bytes = |Thumbnail(_, s, d, _)| nv12_scale_bytes(s, d))]
fn thumbnail_nv12(input: &mut Input) -> u8 {
	run_nv12(input)
}

fn main() {
	swole::main();
}
