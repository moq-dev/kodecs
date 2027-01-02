//! Convert and scale on native Rust and bare WebAssembly, and check that each writes the same bytes.
//!
//! `tests/accuracy.rs` holds native Rust to within one of the exact equations, which the digest
//! carries over to WebAssembly.
#![forbid(unsafe_code)]

use kodecs_yuv::*;

#[path = "../tests/outputs/mod.rs"]
mod outputs;

#[path = "../src/resize/order.rs"]
mod order;
use order::Order;

/// The losing intermediate has 2^32 pixels. Evaluate the one-dimensional reference
/// once: complementary pairs average to 127.5 for either symmetric filter.
fn extreme_aspects() {
	const N: usize = 1 << 16;
	let wide = Size { width: N, height: 1 };
	let tall = Size { width: 1, height: N };
	assert_eq!(Order::choose(wide, tall, N, 1, true), Order::Horizontal);
	assert_eq!(Order::choose(tall, wide, 1, N, true), Order::Vertical);
	let input: Vec<u8> = (0..N).flat_map(|i| [i as u8, (i % 2) as u8 * 255, 173]).collect();
	let mut pixels = vec![0; input.len()];
	for (src, dst) in [(wide, tall), (tall, wide)] {
		for filter in [Filter::Bilinear, Filter::CatmullRom] {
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

/// FNV-1a of every output, in order.
const DIGEST: u64 = 11_944_592_893_429_304_401;

fn check() {
	extreme_aspects();
	let mut digest = 0xcbf2_9ce4_8422_2325_u64;
	for &byte in outputs::outputs().iter().flatten() {
		digest = (digest ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
	}
	assert_eq!(digest, DIGEST);
}

fn main() {
	check();
}

#[test]
fn parity() {
	check();
}
