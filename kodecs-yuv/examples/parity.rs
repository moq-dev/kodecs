//! Convert and scale on native Rust and bare WebAssembly, and check that each writes the same bytes.
//!
//! `tests/accuracy.rs` holds native Rust to within one of the exact equations, which the digest
//! carries over to WebAssembly.
#![forbid(unsafe_code)]

use kodecs_yuv::*;

#[path = "../tests/outputs/mod.rs"]
mod outputs;

/// FNV-1a of every output, in order.
const DIGEST: u64 = 2_171_142_362_871_153_469;

fn check() {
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
