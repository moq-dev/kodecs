use super::{Decoder, Encoder, low_mask};
use crate::Error;

const ICDF: [u8; 5] = [200, 120, 60, 10, 0];

fn random(mut state: u32) -> impl FnMut() -> u32 {
	move || {
		state ^= state << 13;
		state ^= state >> 17;
		state ^= state << 5;
		state
	}
}

#[derive(Clone, Copy)]
enum Operation {
	Interval { symbol: u32, total: u32 },
	Binary { symbol: u32, bits: u32 },
	Bit { value: bool, logp: u32 },
	Icdf(usize),
	Uint { value: u32, total: u32 },
	Raw { value: u32, bits: u32 },
}

impl Operation {
	fn random(rand: &mut impl FnMut() -> u32) -> Self {
		match rand() % 6 {
			0 => {
				let total = 2 + rand() % 1000;
				Self::Interval {
					symbol: rand() % total,
					total,
				}
			}
			1 => {
				let bits = 1 + rand() % 15;
				Self::Binary {
					symbol: rand() & low_mask(bits),
					bits,
				}
			}
			2 => {
				let logp = rand() % 16;
				Self::Bit {
					value: logp == 0 || rand() & 1 != 0,
					logp,
				}
			}
			3 => Self::Icdf(rand() as usize % ICDF.len()),
			4 => {
				let total = [2, 256, 257, 65_537, u32::MAX][rand() as usize % 5];
				Self::Uint {
					value: rand() % total,
					total,
				}
			}
			_ => {
				let bits = 1 + rand() % 25;
				Self::Raw {
					value: rand() & low_mask(bits),
					bits,
				}
			}
		}
	}

	fn expected(self) -> u32 {
		match self {
			Self::Interval { symbol, .. } | Self::Binary { symbol, .. } => symbol,
			Self::Bit { value, .. } => value.into(),
			Self::Icdf(index) => index as u32,
			Self::Uint { value, .. } | Self::Raw { value, .. } => value,
		}
	}

	fn encode(self, encoder: &mut Encoder) {
		let before = encoder.tell_frac();
		match self {
			Self::Interval { symbol, total } => encoder.encode(symbol..symbol + 1, total),
			Self::Binary { symbol, bits } => encoder.encode_bin(symbol..symbol + 1, bits),
			Self::Bit { value, logp } => encoder.bit_logp(value, logp),
			Self::Icdf(index) => encoder.icdf(index, &ICDF, 8),
			Self::Uint { value, total } => encoder.uint(value, total),
			Self::Raw { value, bits } => encoder.bits(value, bits),
		}
		assert!(encoder.tell_frac() >= before);
		assert_eq!(encoder.tell(), encoder.tell_frac().div_ceil(8));
	}

	fn decode(self, decoder: &mut Decoder) -> u32 {
		match self {
			Self::Interval { total, .. } => {
				let symbol = decoder.decode(total);
				let index = symbol.index();
				symbol.update(index..index + 1);
				index
			}
			Self::Binary { bits, .. } => {
				let symbol = decoder.decode_bin(bits);
				let index = symbol.index();
				symbol.update(index..index + 1);
				index
			}
			Self::Bit { logp, .. } => decoder.bit_logp(logp).into(),
			Self::Icdf(_) => decoder.icdf(&ICDF, 8) as u32,
			Self::Uint { total, .. } => decoder.uint(total),
			Self::Raw { bits, .. } => decoder.bits(bits),
		}
	}
}

// Bit exactness against C is checked end to end, by kodecs-opus-harness's encode and decode
// tests; these check the coder against itself.

#[test]
fn mixed_operations_round_trip() {
	let mut rand = random(0x0123_4567);
	for _ in 0..128 {
		let operations: [_; 64] = std::array::from_fn(|_| Operation::random(&mut rand));
		let mut buf = [0xa5; 256];
		let mut encoder = Encoder::new(&mut buf);
		for op in operations {
			op.encode(&mut encoder);
		}
		// By now raw bytes have already been written at the old end.
		encoder.shrink(192);
		let encoded = encoder.finish().unwrap();
		assert_eq!(encoded.len(), 192);

		let mut decoder = Decoder::new(encoded);
		for op in operations {
			assert_eq!(op.decode(&mut decoder), op.expected());
		}
		assert!(!decoder.has_error());
	}
}

#[test]
fn truncated_input_and_invalid_integers_decode_without_panicking() {
	let mut rand = random(0xdead_beef);
	for len in (0..=40).cycle().take(2_000) {
		let bytes: Vec<u8> = (0..len).map(|_| rand() as u8).collect();
		let mut decoder = Decoder::new(&bytes);
		for _ in 0..64 {
			Operation::random(&mut rand).decode(&mut decoder);
		}
	}
	let mut decoder = Decoder::new(&[0xff; 8]);
	let op = Operation::Uint { value: 0, total: 257 };
	assert_eq!(op.decode(&mut decoder), 256);
	assert!(decoder.has_error());
}

#[test]
fn patching_round_trips_or_fails_on_short_buffers() {
	for prefix_bytes in [0, 1, 2] {
		for capacity in 0..=8 {
			let mut buf = [0xa5; 8];
			let mut encoder = Encoder::new(&mut buf[..capacity]);
			Operation::Binary { symbol: 0, bits: 3 }.encode(&mut encoder);
			for _ in 0..prefix_bytes {
				Operation::Binary { symbol: 42, bits: 8 }.encode(&mut encoder);
			}
			encoder.patch_initial_bits(5, 3);
			Operation::Raw { value: 0x3f, bits: 6 }.encode(&mut encoder);
			// Three bits, the prefix bytes, and six raw bits, plus the range coder's flush.
			let needed = (3 + 8 * prefix_bytes + 6usize).div_ceil(8);
			let Ok(encoded) = encoder.finish() else {
				assert!(
					capacity <= needed,
					"{prefix_bytes} prefix bytes failed to fit {capacity} bytes"
				);
				continue;
			};
			let mut decoder = Decoder::new(encoded);
			assert_eq!(decoder.decode_bin(3).index(), 5);
		}
	}
	let mut buf = [0; 1];
	let mut encoder = Encoder::new(&mut buf);
	encoder.patch_initial_bits(1, 1);
	assert_eq!(encoder.finish(), Err(Error::InvalidState));
}

#[test]
fn sixteen_bit_icdf_accepts_frequencies_above_a_byte() {
	const TABLE: [u16; 3] = [800, 200, 0];
	let mut buf = [0; 4];
	let mut encoder = Encoder::new(&mut buf);
	for index in [2, 0, 1] {
		encoder.icdf(index, &TABLE, 10);
	}
	let mut decoder = Decoder::new(encoder.finish().unwrap());
	for index in [2, 0, 1] {
		assert_eq!(decoder.icdf(&TABLE, 10), index);
	}
}

#[test]
fn icdf_assigns_division_remainder_to_the_first_symbol() {
	const TABLE: [u8; 3] = [128, 100, 0];
	let mut buf = [0; 4];
	let mut encoder = Encoder::new(&mut buf);
	// A ternary symbol leaves a range that is not divisible by the table's total. The remainder,
	// 42, goes to the first symbol as libopus gives it, so symbol 1 keeps exactly (128 - 100) *
	// (range >> 7). The bytes are C libopus 1.6.1's.
	Operation::Interval { symbol: 1, total: 3 }.encode(&mut encoder);
	encoder.icdf(1, &TABLE, 7);
	assert_eq!(encoder.range(), 28 * (715_827_882 >> 7));
	assert_eq!(encoder.finish().unwrap(), [88, 0, 0, 0]);
}
