//! 720p NV12 scaling ladder, 720p RGB<->NV12 conversions, and host memcpy ceilings.
//! Run with `just bench -- -p kodecs-yuv --bench scale`.
#![forbid(unsafe_code)]

mod common;

use std::fmt;

use common::{COLOR, FHD, HD, Input, UHD, nv12, nv12_scale_bytes, pattern, run_nv12, setup_nv12};
use kodecs_yuv::{Filter, Packed, Plane, Size, from_rgb, to_rgb};
use swole::bench;

/// A 16:9 NV12 picture rounded down to an even width (16x10 for the thumbnail).
fn size(height: usize) -> Size {
	Size {
		width: height * 16 / 9 / 2 * 2,
		height,
	}
}

fn setup_bilinear(height: usize) -> Input {
	setup_nv12(HD, size(height), Filter::Bilinear)
}

fn setup_catmull_rom(height: usize) -> Input {
	setup_nv12(HD, size(height), Filter::CatmullRom)
}

fn setup_mitchell(height: usize) -> Input {
	setup_nv12(HD, size(height), Filter::Mitchell)
}

fn setup_lanczos3(height: usize) -> Input {
	setup_nv12(HD, size(height), Filter::Lanczos3)
}

#[derive(Clone, Copy)]
struct Upscale(usize, Filter);

impl fmt::Display for Upscale {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}p-{:?}", self.0, self.1)
	}
}

fn setup_upscale(Upscale(height, filter): Upscale) -> Input {
	setup_nv12(size(height), HD, filter)
}

#[bench(args = [10, 180, 360, 1080], setup = setup_bilinear, bytes = |h| nv12_scale_bytes(HD, size(h)))]
fn bilinear(input: &mut Input) -> u8 {
	run_nv12(input)
}

#[bench(args = [10, 180, 360, 1080], setup = setup_catmull_rom, bytes = |h| nv12_scale_bytes(HD, size(h)))]
fn catmull_rom(input: &mut Input) -> u8 {
	run_nv12(input)
}

#[bench(args = [10, 180, 360, 1080], setup = setup_mitchell, bytes = |h| nv12_scale_bytes(HD, size(h)))]
fn mitchell(input: &mut Input) -> u8 {
	run_nv12(input)
}

#[bench(args = [10, 180, 360, 1080], setup = setup_lanczos3, bytes = |h| nv12_scale_bytes(HD, size(h)))]
fn lanczos3(input: &mut Input) -> u8 {
	run_nv12(input)
}

fn upscales() -> impl Iterator<Item = Upscale> {
	[180, 360].into_iter().flat_map(|height| {
		[Filter::Bilinear, Filter::CatmullRom, Filter::Mitchell, Filter::Lanczos3]
			.into_iter()
			.map(move |filter| Upscale(height, filter))
	})
}

#[bench(args = upscales(), setup = setup_upscale, bytes = |Upscale(h, _)| nv12_scale_bytes(size(h), HD))]
fn to_720(input: &mut Input) -> u8 {
	run_nv12(input)
}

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

const HD_RGBA_NV12_BYTES: u64 = (HD.width * HD.height * 11 / 2) as u64;

#[bench(setup = picture, bytes = HD_RGBA_NV12_BYTES)]
fn rgba_to_nv12(input: &mut Picture) -> u8 {
	let src = Plane {
		data: &input.rgba[..],
		stride: 4 * HD.width,
	};
	from_rgb(
		HD,
		src,
		Packed::Rgba,
		nv12(&mut input.y, &mut input.uv, HD.width),
		COLOR,
	)
	.unwrap();
	input.y[0]
}

#[bench(setup = picture, bytes = HD_RGBA_NV12_BYTES)]
fn nv12_to_rgba(input: &mut Picture) -> u8 {
	let dst = Plane {
		data: &mut input.rgba[..],
		stride: 4 * HD.width,
	};
	to_rgb(HD, nv12(&input.y, &input.uv, HD.width), dst, Packed::Rgba, COLOR).unwrap();
	input.rgba[0]
}

// ---- Host memory-bandwidth ceilings (read + write bytes = 2 * len)

#[derive(Clone, Copy)]
struct MemcpyCase(&'static str, usize);

impl fmt::Display for MemcpyCase {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(self.0)
	}
}

fn memcpy_cases() -> [MemcpyCase; 3] {
	[
		// Fits comfortably in per-core L2 cache (512 KiB read + 512 KiB write = 1 MiB).
		MemcpyCase("l2-1MB", 512 * 1024),
		// Matches 1080p RGBA <-> NV12 read+write footprint (11.4 MB).
		MemcpyCase("1080p-11MB", FHD.width * FHD.height * 11 / 4),
		// Matches 4K RGBA <-> NV12 read+write footprint (45.6 MB).
		MemcpyCase("4k-46MB", UHD.width * UHD.height * 11 / 4),
	]
}

struct CopyBuf {
	src: Vec<u8>,
	dst: Vec<u8>,
}

fn setup_memcpy(MemcpyCase(_, len): MemcpyCase) -> CopyBuf {
	CopyBuf {
		src: pattern(len, 99),
		dst: vec![0; len],
	}
}

#[bench(args = memcpy_cases(), setup = setup_memcpy, bytes = |MemcpyCase(_, len)| 2 * len as u64)]
fn memcpy_floor(buf: &mut CopyBuf) -> u8 {
	buf.dst.copy_from_slice(&buf.src);
	buf.dst[0]
}

fn main() {
	swole::main();
}
