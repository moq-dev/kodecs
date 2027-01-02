//! Submitted NV12 bytes per call, compared with a single copy of the same size.
//! Run with `just bench -- -p kodecs-mediacodec --features fuzz --bench upload`.
use std::hint::black_box;
use std::mem::MaybeUninit;

use kodecs_mediacodec::{encode::I420, fuzz};
use swole::bench;

#[derive(Clone, Copy)]
struct Case {
	height: usize,
	stride: usize,
}

impl Case {
	fn width(self) -> usize {
		self.height * 16 / 9
	}

	fn bytes(self) -> usize {
		// The final chroma row stops at the last real sample.
		self.stride * (self.height * 3 / 2 - 1) + self.width()
	}
}

impl std::fmt::Display for Case {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(f, "{}p-stride{}", self.height, self.stride)
	}
}

fn cases() -> impl Iterator<Item = Case> {
	[1080usize, 2160].into_iter().flat_map(|height| {
		let width = height * 16 / 9;
		[width, width.next_power_of_two()].map(|stride| Case { height, stride })
	})
}

struct Picture<T> {
	case: Case,
	src: Vec<u8>,
	dst: Vec<T>,
}

fn setup<T: Clone>(case: Case, init: T) -> Picture<T> {
	Picture {
		case,
		src: (0..case.bytes())
			.map(|i| ((i as u32).wrapping_mul(2_654_435_761) >> 24) as u8)
			.collect(),
		dst: vec![init; case.bytes()],
	}
}

fn copy_input(case: Case) -> Picture<u8> {
	let mut p = setup(case, 0);
	memcpy(&mut p);
	assert_eq!(p.dst, p.src);
	p
}

#[bench(args = cases(), setup = copy_input, bytes = Case::bytes)]
fn memcpy(p: &mut Picture<u8>) {
	p.dst.copy_from_slice(&p.src);
	black_box(&p.dst);
}

fn upload_input(case: Case) -> Picture<MaybeUninit<u8>> {
	let mut p = setup(case, MaybeUninit::new(0));
	fill_nv12(&mut p);
	let width = case.width();
	let y = width * case.height;
	for (i, out) in p.dst.iter().enumerate() {
		let (row, x) = (i / case.stride, i % case.stride);
		let src = if row < case.height {
			row * width + x.min(width - 1)
		} else {
			y + (x % 2) * (y / 4) + (row - case.height) * (width / 2) + (x / 2).min(width / 2 - 1)
		};
		// SAFETY: setup initialized the whole buffer before the upload.
		assert_eq!(unsafe { out.assume_init() }, p.src[src]);
	}
	p
}

#[bench(args = cases(), setup = upload_input, bytes = Case::bytes)]
fn fill_nv12(p: &mut Picture<MaybeUninit<u8>>) {
	let Case { height, stride } = p.case;
	let width = p.case.width();
	let (y, uv) = p.src.split_at(width * height);
	let (u, v) = uv.split_at(y.len() / 4);
	let frame = I420 {
		y,
		u,
		v: &v[..u.len()],
		stride_y: width,
		stride_u: width / 2,
		stride_v: width / 2,
	};
	assert_eq!(
		fuzz::upload(&mut p.dst, frame, width, height, stride).unwrap(),
		p.dst.len()
	);
	black_box(&p.dst);
}

fn main() {
	swole::main();
}
