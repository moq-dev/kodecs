//! Convert or resize one NV12 picture. Run with `just bench -- -p kodecs-yuv --bench scale`.
#![forbid(unsafe_code)]

use kodecs_yuv::{Color, Filter, Matrix, Nv12, Packed, Plane, Range, Size, Yuv, YuvScaler, from_rgb, to_rgb};
use swole::bench;

struct Input {
	scaler: YuvScaler,
	src: Vec<u8>,
	dst: Vec<u8>,
	widths: (usize, usize),
	luma: (usize, usize),
}

/// A 16:9 NV12 picture rounded down to an even width (16x10 for the thumbnail).
fn size(height: usize) -> Size {
	Size {
		width: height * 16 / 9 / 2 * 2,
		height,
	}
}

fn setup(input: Size, output: Size, filter: Filter) -> Input {
	let luma = (input.width * input.height, output.width * output.height);
	Input {
		scaler: YuvScaler::new(input, output, filter).unwrap(),
		src: (0..luma.0 as u32 * 3 / 2)
			.map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
			.collect(),
		dst: vec![0; luma.1 * 3 / 2],
		widths: (input.width, output.width),
		luma,
	}
}

fn setup_bilinear(height: usize) -> Input {
	setup(HD, size(height), Filter::Bilinear)
}

fn setup_catmull_rom(height: usize) -> Input {
	setup(HD, size(height), Filter::CatmullRom)
}

fn setup_mitchell(height: usize) -> Input {
	setup(HD, size(height), Filter::Mitchell)
}

fn setup_lanczos3(height: usize) -> Input {
	setup(HD, size(height), Filter::Lanczos3)
}

#[derive(Clone, Copy)]
struct Upscale(usize, Filter);

impl std::fmt::Display for Upscale {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(f, "{}p-{:?}", self.0, self.1)
	}
}

fn setup_upscale(Upscale(height, filter): Upscale) -> Input {
	setup(size(height), HD, filter)
}

fn run(input: &mut Input) -> u8 {
	let (y, uv) = input.src.split_at(input.luma.0);
	let (to_y, to_uv) = input.dst.split_at_mut(input.luma.1);
	let (from, to) = input.widths;
	let src = Nv12 {
		y: Plane { data: y, stride: from },
		uv: Plane { data: uv, stride: from },
	};
	let dst = Nv12 {
		y: Plane { data: to_y, stride: to },
		uv: Plane {
			data: to_uv,
			stride: to,
		},
	};
	input.scaler.scale_nv12(src, dst).unwrap();
	input.dst[0]
}

#[bench(args = [10, 180, 360, 1080], setup = setup_bilinear)]
fn bilinear(input: &mut Input) -> u8 {
	run(input)
}

#[bench(args = [10, 180, 360, 1080], setup = setup_catmull_rom)]
fn catmull_rom(input: &mut Input) -> u8 {
	run(input)
}

#[bench(args = [180, 360], setup = setup_mitchell)]
fn mitchell(input: &mut Input) -> u8 {
	run(input)
}

#[bench(args = [180, 360], setup = setup_lanczos3)]
fn lanczos3(input: &mut Input) -> u8 {
	run(input)
}

fn upscales() -> impl Iterator<Item = Upscale> {
	[180, 360].into_iter().flat_map(|height| {
		[Filter::Bilinear, Filter::CatmullRom, Filter::Mitchell, Filter::Lanczos3]
			.into_iter()
			.map(move |filter| Upscale(height, filter))
	})
}

#[bench(args = upscales(), setup = setup_upscale)]
fn to_720(input: &mut Input) -> u8 {
	run(input)
}

fn main() {
	swole::main();
}

const HD: Size = Size {
	width: 1280,
	height: 720,
};
const COLOR: Color = Color {
	matrix: Matrix::Bt709,
	range: Range::Limited,
};

struct Picture {
	rgba: Vec<u8>,
	y: Vec<u8>,
	uv: Vec<u8>,
}

fn picture() -> Picture {
	let pixels = HD.width * HD.height;
	let bytes = |n| (0..n).map(|i: usize| i.wrapping_mul(37) as u8).collect();
	Picture {
		rgba: bytes(4 * pixels),
		y: bytes(pixels),
		uv: bytes(pixels / 2),
	}
}

fn nv12<B>(y: B, uv: B) -> Yuv<B> {
	Yuv::Nv12(Nv12 {
		y: Plane {
			data: y,
			stride: HD.width,
		},
		uv: Plane {
			data: uv,
			stride: HD.width,
		},
	})
}

#[bench(setup = picture)]
fn rgba_to_nv12(input: &mut Picture) -> u8 {
	let src = Plane {
		data: &input.rgba[..],
		stride: 4 * HD.width,
	};
	from_rgb(HD, src, Packed::Rgba, nv12(&mut input.y, &mut input.uv), COLOR).unwrap();
	input.y[0]
}

#[bench(setup = picture)]
fn nv12_to_rgba(input: &mut Picture) -> u8 {
	let dst = Plane {
		data: &mut input.rgba[..],
		stride: 4 * HD.width,
	};
	to_rgb(HD, nv12(&input.y, &input.uv), dst, Packed::Rgba, COLOR).unwrap();
	input.rgba[0]
}
