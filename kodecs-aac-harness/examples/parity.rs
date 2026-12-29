//! Replay exactly what the Rattle interpreter ran, including on bare wasm32.
#![forbid(unsafe_code)]

use kodecs_aac::internals::allow_avx2;
use kodecs_aac::{ChannelLayout, Encoder, SampleRate};

mod adts {
	pub use kodecs_aac::internals::parse_adts;
}
mod config {
	pub use kodecs_aac::internals::{Config, Signal, parse_config};
}
mod encode {
	pub use kodecs_aac::internals::{EncodeError, State, encode, load, plan};
}
mod error {
	pub use kodecs_aac::Error;
}
mod huffman {
	pub use kodecs_aac::internals::spectral;
}
mod frame {
	pub use kodecs_aac::internals::packet;
}
mod filterbank {
	pub use kodecs_aac::internals::{Scratch, Sequence, Shape, analyze, render, synthesize};
}
mod planes {
	pub use kodecs_aac::internals::interleave;
}
mod qmf {
	pub use kodecs_aac::internals::{QmfScratch, join, split};
}

#[path = "../../kodecs-aac/src/bit_cases.rt"]
#[rustfmt::skip]
mod bit_cases;
#[path = "../../kodecs-aac/src/cases.rt"]
#[rustfmt::skip]
mod cases;
#[path = "../../kodecs-aac/src/encode_cases.rt"]
#[rustfmt::skip]
mod encode_cases;

// Pin the public encoder independently of regenerated interpreter records.
// Use integer noise and exact powers of two so all targets see the same attacks and quiet frames.
fn packet_hash() -> u64 {
	let mut encoder = Encoder::new(SampleRate::Hz48000, ChannelLayout::Stereo, 128_000).unwrap();
	let mut packet = vec![0; encoder.max_packet_len()];
	let mut samples = [0.0; 2048];
	let mut seed = 0x1234_5678_u32;
	let mut hash = 0xcbf2_9ce4_8422_2325_u64;
	for gain in [0.0, 0.25, 0.25, 0.5, 0.0, 1.0 / 1024.0, 0.125, 0.0] {
		for x in &mut samples {
			seed ^= seed << 13;
			seed ^= seed >> 17;
			seed ^= seed << 5;
			*x = f32::from((seed >> 16) as i16) * (gain / 32768.0);
		}
		let len = encoder.encode_interleaved(&samples, &mut packet).unwrap();
		for byte in (len as u32)
			.to_le_bytes()
			.into_iter()
			.chain(packet[..len].iter().copied())
		{
			hash = (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
		}
	}
	hash
}

fn replay() {
	assert_eq!(packet_hash(), 16_544_061_687_387_780_677);
	let mut seen = [false; 7];
	for line in include_str!("../../kodecs-aac/mir/cases.txt").lines() {
		let mut parts = line.split(' ');
		let name = parts.next().unwrap();
		let hex = parts.next().unwrap();
		let bytes: Vec<_> = (0..hex.len())
			.step_by(2)
			.map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
			.collect();
		let expected: u64 = parts.next().unwrap().parse().unwrap();
		let (index, actual) = match name {
			"config_cases" => (0, bit_cases::config_cases(&bytes)),
			"adts_cases" => (1, bit_cases::adts_cases(&bytes)),
			"spectral_cases" => (2, bit_cases::spectral_cases(&bytes)),
			"filterbank_cases" => (3, cases::filterbank_cases(&bytes)),
			"qmf_cases" => (4, cases::qmf_cases(&bytes)),
			"block_cases" => (5, bit_cases::block_cases(&bytes)),
			"encode_cases" => (6, encode_cases::encode_cases(&bytes)),
			_ => panic!("unknown parity case {name}"),
		};
		assert_eq!(actual, expected, "{name} {hex}");
		seen[index] = true;
	}
	assert!(seen.into_iter().all(|v| v));
}

fn main() {
	allow_avx2(false);
	replay();
	if allow_avx2(true) {
		replay();
	}
}

#[test]
fn interpreter() {
	main();
}
