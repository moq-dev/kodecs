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

/// From 1280x720 to these heights, or to 16x10, whose windows have hundreds of samples.
fn setup(height: usize, filter: Filter) -> Input {
	let input = Size {
		width: 1280,
		height: 720,
	};
	let output = Size {
		width: height * 16 / 9 / 2 * 2,
		height,
	};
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
	setup(height, Filter::Bilinear)
}

fn setup_catmull_rom(height: usize) -> Input {
	setup(height, Filter::CatmullRom)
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

#[bench(args = [10, 360, 1080], setup = setup_bilinear)]
fn bilinear(input: &mut Input) -> u8 {
	run(input)
}

#[bench(args = [10, 360, 1080], setup = setup_catmull_rom)]
fn catmull_rom(input: &mut Input) -> u8 {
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
