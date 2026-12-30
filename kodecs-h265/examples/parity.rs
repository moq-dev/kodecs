//! Run the kernels on native Rust and bare WebAssembly.
//!
//! Those of intra prediction and residuals must write the same samples: the crate's tests compare the native ones with their
//! scalar twins, which the digest carries over to WebAssembly. Those of inter prediction are compared with their twins here.
#![forbid(unsafe_code)]

use kodecs_h265::decode::mc::*;

#[path = "../src/decode/mc/check.rs"]
mod check;

/// FNV-1a of the samples of every block.
const DIGEST: u64 = 220_855_343_955_354_024;

/// Every size and mode of luma and chroma, with each kind of residual that has one.
fn intra() {
	use kodecs_h265::ScalingLists;
	use kodecs_h265::decode::{Coefficient, Factors, Kind, LINE, Residual, predict};

	let mut digest = 0xcbf2_9ce4_8422_2325_u64;
	let mut state = 265_u64;
	let mut random = || {
		state = state
			.wrapping_mul(0x5851_f42d_4c95_7f2d)
			.wrapping_add(0x1405_7b7e_f767_814f);
		state >> 32
	};
	let factors = Factors::new(&ScalingLists::inferred());
	let mut residual = Residual::new();
	for index in 0..4 * 35 * 8_u32 {
		let (log2_size, mode, luma) = (2 + index % 4, (index / 4 % 35) as u8, index / 140 % 2 == 0);
		let n = 1 << log2_size;
		// Half of the lines are flat enough for the strong filter.
		let spread = if index / 280 % 2 == 0 { 4 } else { 256 };
		let line: [u8; LINE] = std::array::from_fn(|_| (random() % spread) as u8);
		let available = if random() % 2 == 0 { u64::MAX } else { random() };
		let mut samples = vec![0; n * n];
		assert!(predict(&mut samples, n, &line, available, log2_size, mode, luma, true));
		residual.start(log2_size);
		for _ in 0..random() % 40 {
			let at = ((random() as usize % n) << 5) | (random() as usize % n);
			let level = Coefficient {
				at: at as u16,
				value: random() as i16 >> (random() % 16),
			};
			let factor = factors.at(log2_size, random() as usize % 6, level.at);
			residual.scale(level, factor, (random() % 52) as u8);
		}
		residual.invert(match random() % 4 {
			0 if n == 4 => Kind::Sine,
			1 => Kind::Skip,
			2 => Kind::Bypass,
			_ => Kind::Cosine,
		});
		assert!(residual.add(&mut samples, n));
		for sample in samples {
			digest = (digest ^ u64::from(sample)).wrapping_mul(0x100_0000_01b3);
		}
	}
	assert_eq!(digest, DIGEST);
}

fn main() {
	intra();
	check::sweep();
}

#[test]
fn parity() {
	intra();
	check::sweep();
}
