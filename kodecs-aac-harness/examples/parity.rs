//! Replay exactly what the Rattle interpreter ran, including on bare wasm32.
#![forbid(unsafe_code)]

#[cfg(mir2rs_test_sets)]
use kodecs_aac::internals::allow_avx2;
use kodecs_aac::{ChannelLayout, Encoder, SampleRate};

mod adts {
	pub use kodecs_aac::internals::{adts_config, parse_adts};
}
mod config {
	pub use kodecs_aac::internals::{Config, Signal, parse_config};
}
mod decoder {
	pub use kodecs_aac::internals::{Core, Image, Replica, Room, Session, decode, reset, sizes};
}
mod encode {
	pub use kodecs_aac::internals::{EncodeError, State, encode, load, plan};
}
mod error {
	pub use kodecs_aac::Error;
}
mod hf {
	pub use kodecs_aac::internals::{High, Matrix, reconstruct, synthesize_bands};
}
mod hybrid {
	pub use kodecs_aac::internals::{Stereo, stereo_bands};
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
	pub use kodecs_aac::internals::{interleave, weave};
}
mod qmf {
	pub use kodecs_aac::internals::{QmfScratch, join, split};
}
mod sbr {
	pub use kodecs_aac::internals::{SbrFrame, side_info};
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
#[path = "../../kodecs-aac/src/he_cases.rt"]
#[rustfmt::skip]
mod he_cases;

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

// Compare buffering across a whole section to starting fresh at every group.
fn spectral_sections() {
	let mut data = [0u8; 96];
	let mut seed = 0x78ab_cdef_u32;
	for byte in &mut data {
		seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
		*byte = (seed >> 24) as u8;
	}
	for book in 1..=11 {
		let width = if book <= 4 { 4 } else { 2 };
		for start in 0..8 {
			for len in [0, 1, 7, 8, 9, 17, 31, data.len()] {
				let bytes = &data[..len];
				let mut groups = [0; 96];
				let expected = groups
					.chunks_exact_mut(width)
					.try_fold(start, |at, group| huffman::spectral(bytes, at, book, group));
				let mut lines = [0; 96];
				let end = huffman::spectral(bytes, start, book, &mut lines);
				assert_eq!(end, expected, "book {book}, start {start}, bytes {len}");
				if end.is_ok() {
					assert_eq!(lines, groups);
				}
			}
		}
	}

	// Book 11. Six zero pairs leave only 33 bits in the first lookahead.
	// The next pair needs 49 bits (00100, signs 10, two 21-bit escapes).
	let data = [0, 0, 0, 0x25, 0xfe, 0xff, 0xff, 0xf7, 0xff, 0x80, 0];
	let mut lines = [0; 18];
	assert_eq!(huffman::spectral(&data, 0, 11, &mut lines), Ok(81));
	assert_eq!(lines, [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, -8191, 8191, 0, 0, 0, 0]);
	assert_eq!(
		huffman::spectral(&data[..9], 0, 11, &mut lines),
		Err(error::Error::Truncated)
	);
}

fn replay() {
	spectral_sections();
	assert_eq!(packet_hash(), 16_544_061_687_387_780_677);
	for function in [
		"config_cases",
		"adts_cases",
		"spectral_cases",
		"filterbank_cases",
		"qmf_cases",
		"block_cases",
		"packet_cases",
		"encode_cases",
		"sbr_cases",
		"ps_cases",
	] {
		check(function);
	}
}

/// Compare one function with the interpreter. Miri runs only the cases that snek tagged as quick.
fn check(function: &str) {
	let run = match function {
		"config_cases" => bit_cases::config_cases,
		"adts_cases" => bit_cases::adts_cases,
		"spectral_cases" => bit_cases::spectral_cases,
		"filterbank_cases" => cases::filterbank_cases,
		"qmf_cases" => cases::qmf_cases,
		"packet_cases" => bit_cases::packet_cases,
		"block_cases" => bit_cases::block_cases,
		"encode_cases" => encode_cases::encode_cases,
		"sbr_cases" => he_cases::sbr_cases,
		"ps_cases" => he_cases::ps_cases,
		_ => panic!("unknown parity function {function}"),
	};
	let mut compared = 0;
	for line in include_str!("../../kodecs-aac/mir/cases.txt").lines() {
		let mut parts = line.split(' ');
		if parts.next() != Some(function) || cfg!(miri) && !line.ends_with(" miri") {
			continue;
		}
		let hex = parts.next().unwrap();
		let bytes: Vec<_> = (0..hex.len())
			.step_by(2)
			.map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
			.collect();
		let expected: u64 = parts.next().unwrap().parse().unwrap();
		assert_eq!(run(&bytes), expected, "{function} {hex}");
		compared += 1;
	}
	assert_ne!(compared, 0, "no {function}");
}

fn main() {
	#[cfg(mir2rs_test_sets)]
	allow_avx2(false);
	replay();
	#[cfg(mir2rs_test_sets)]
	if allow_avx2(true) {
		replay();
	}
}

#[test]
#[cfg_attr(miri, ignore = "it takes minutes, so the tests below take its quick cases")]
fn interpreter() {
	main();
}

/// Apart from each other, so `just miri` can run them at once.
#[cfg(miri)]
mod quick {
	use super::check;

	#[test]
	fn config() {
		check("config_cases");
	}

	#[test]
	fn adts() {
		check("adts_cases");
	}

	#[test]
	fn spectral() {
		check("spectral_cases");
	}

	#[test]
	fn filterbank() {
		check("filterbank_cases");
	}

	#[test]
	fn qmf() {
		check("qmf_cases");
	}
}
