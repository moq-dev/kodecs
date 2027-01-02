//! Convert and scale on native Rust and bare WebAssembly, and check that each writes the same bytes.
//!
//! `tests/accuracy.rs` holds native Rust to within one of the exact equations, which the digest
//! carries over to WebAssembly.
#![forbid(unsafe_code)]

use kodecs_yuv::*;

#[path = "../tests/outputs/mod.rs"]
mod outputs;

/// The losing intermediate has 2^32 pixels. Evaluate the one-dimensional reference
/// once: complementary pairs average to 127.5 for every symmetric filter.
fn extreme_aspects() {
	const N: usize = 1 << 16;
	let wide = Size { width: N, height: 1 };
	let tall = Size { width: 1, height: N };
	let input: Vec<u8> = (0..N).flat_map(|i| [i as u8, (i % 2) as u8 * 255, 173]).collect();
	let mut pixels = vec![0; input.len()];
	for (src, dst) in [(wide, tall), (tall, wide)] {
		for filter in [Filter::Bilinear, Filter::CatmullRom, Filter::Mitchell, Filter::Lanczos3] {
			pixels.fill(0);
			let mut scaler = PackedScaler::new(src, dst, filter).unwrap();
			scaler
				.scale(
					Plane {
						data: &input,
						stride: src.width * 3,
					},
					Plane {
						data: &mut pixels,
						stride: dst.width * 3,
					},
					Packed::Rgb,
				)
				.unwrap();
			for rgb in pixels.as_chunks::<3>().0 {
				assert!(rgb[0].abs_diff(128) <= 1 && rgb[1].abs_diff(128) <= 1);
				assert_eq!(rgb[2], 173);
			}
		}
	}
}

fn identity() {
	let size = Size { width: 33, height: 17 };
	let src: Vec<u8> = (0..33 * 17 * 3).map(|i| (i * 97) as u8).collect();
	for filter in [Filter::Bilinear, Filter::CatmullRom, Filter::Mitchell, Filter::Lanczos3] {
		let mut dst = vec![0; src.len()];
		PackedScaler::new(size, size, filter)
			.unwrap()
			.scale(
				Plane { data: &src, stride: 99 },
				Plane {
					data: &mut dst,
					stride: 99,
				},
				Packed::Rgb,
			)
			.unwrap();
		assert_eq!(dst, src);
	}
}

/// FNV-1a of every output, in order. Keep the original digest fixed.
const DIGEST: u64 = 11_944_592_893_429_304_401;

fn fnv1a(chunks: &[Vec<u8>]) -> u64 {
	let mut digest = 0xcbf2_9ce4_8422_2325_u64;
	for &byte in chunks.iter().flatten() {
		digest = (digest ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
	}
	digest
}

fn digest(filters: &[Filter]) -> u64 {
	fnv1a(&outputs::outputs(filters))
}

/// FNV-1a of `extended_outputs` covering WideBands, HorizontalBands, and YUYV->I420 repack.
const EXTENDED_DIGEST: u64 = 4_120_694_572_604_325_331;

fn check() {
	identity();
	extreme_aspects();
	assert_eq!(digest(&[Filter::Bilinear, Filter::CatmullRom]), DIGEST);
	assert_eq!(
		digest(&[Filter::Mitchell, Filter::Lanczos3]),
		12_634_823_342_318_554_914
	);
	assert_eq!(
		fnv1a(&outputs::extended_outputs(&[
			Filter::Bilinear,
			Filter::CatmullRom,
			Filter::Mitchell,
			Filter::Lanczos3,
		])),
		EXTENDED_DIGEST
	);
}

fn main() {
	check();
}

#[test]
fn parity() {
	check();
}
