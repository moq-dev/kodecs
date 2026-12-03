use super::{low_mask, Decoder, Encoder};
use crate::celt::entcode::{ec_tell, ec_tell_frac};
use crate::celt::entdec as reference_dec;
use crate::celt::entenc as reference_enc;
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

	fn encode(self, ours: &mut Encoder, theirs: &mut reference_enc::ec_enc) {
		match self {
			Self::Interval { symbol, total } => {
				ours.encode(symbol..symbol + 1, total);
				reference_enc::ec_encode(theirs, symbol, symbol + 1, total);
			}
			Self::Binary { symbol, bits } => {
				ours.encode_bin(symbol..symbol + 1, bits);
				reference_enc::ec_encode_bin(theirs, symbol, symbol + 1, bits);
			}
			Self::Bit { value, logp } => {
				ours.bit_logp(value, logp);
				reference_enc::ec_enc_bit_logp(theirs, value.into(), logp);
			}
			Self::Icdf(index) => {
				ours.icdf(index, &ICDF, 8);
				reference_enc::ec_enc_icdf(theirs, index as i32, &ICDF, 8);
			}
			Self::Uint { value, total } => {
				ours.uint(value, total);
				reference_enc::ec_enc_uint(theirs, value, total);
			}
			Self::Raw { value, bits } => {
				ours.bits(value, bits);
				reference_enc::ec_enc_bits(theirs, value, bits);
			}
		}
		assert_eq!(ours.range(), theirs.rng);
		assert_eq!(ours.range_bytes(), theirs.offs as usize);
		assert_eq!(ours.tell(), ec_tell(theirs) as u32);
		assert_eq!(ours.tell_frac(), ec_tell_frac(theirs));
	}

	fn decode(self, ours: &mut Decoder, theirs: &mut reference_dec::ec_dec) -> u32 {
		let (actual, expected) = match self {
			Self::Interval { total, .. } => {
				let symbol = ours.decode(total);
				let index = symbol.index();
				symbol.update(index..index + 1);
				let c = reference_dec::ec_decode(theirs, total);
				reference_dec::ec_dec_update(theirs, c, c + 1, total);
				(index, c)
			}
			Self::Binary { bits, .. } => {
				let symbol = ours.decode_bin(bits);
				let index = symbol.index();
				symbol.update(index..index + 1);
				let c = reference_dec::ec_decode_bin(theirs, bits);
				reference_dec::ec_dec_update(theirs, c, c + 1, 1 << bits);
				(index, c)
			}
			Self::Bit { logp, .. } => (
				ours.bit_logp(logp).into(),
				reference_dec::ec_dec_bit_logp(theirs, logp) as u32,
			),
			Self::Icdf(_) => (
				ours.icdf(&ICDF, 8) as u32,
				reference_dec::ec_dec_icdf(theirs, &ICDF, 8) as u32,
			),
			Self::Uint { total, .. } => (ours.uint(total), reference_dec::ec_dec_uint(theirs, total)),
			Self::Raw { bits, .. } => (ours.bits(bits), reference_dec::ec_dec_bits(theirs, bits)),
		};
		assert_eq!(actual, expected);
		assert_eq!(ours.range(), theirs.rng);
		assert_eq!(ours.tell(), ec_tell(theirs) as u32);
		assert_eq!(ours.tell_frac(), ec_tell_frac(theirs));
		assert_eq!(ours.has_error(), theirs.error != 0);
		actual
	}
}

#[test]
fn mixed_operations_round_trip_and_match_transpiled() {
	let mut rand = random(0x0123_4567);
	for _ in 0..128 {
		let operations: [_; 64] = std::array::from_fn(|_| Operation::random(&mut rand));
		let mut actual = [0xa5; 256];
		let mut expected = actual;
		let mut ours = Encoder::new(&mut actual);
		let mut theirs = reference_enc::ec_enc_init(&mut expected);
		for op in operations {
			op.encode(&mut ours, &mut theirs);
		}
		// By now raw bytes have already been written at the old end.
		ours.shrink(192);
		reference_enc::ec_enc_shrink(&mut theirs, 192);
		let encoded = ours.finish().unwrap();
		reference_enc::ec_enc_done(&mut theirs);
		assert_eq!(theirs.error, 0);
		assert_eq!(encoded, &expected[..192]);

		let mut ours = Decoder::new(encoded);
		let mut theirs = reference_dec::ec_dec_init(encoded);
		for op in operations {
			assert_eq!(op.decode(&mut ours, &mut theirs), op.expected());
		}
		assert!(!ours.has_error());
	}
}

#[test]
fn truncated_input_and_invalid_integers_match_transpiled() {
	let mut rand = random(0xdead_beef);
	for len in (0..=40).cycle().take(2_000) {
		let bytes: Vec<u8> = (0..len).map(|_| rand() as u8).collect();
		let mut ours = Decoder::new(&bytes);
		let mut theirs = reference_dec::ec_dec_init(&bytes);
		for _ in 0..64 {
			Operation::random(&mut rand).decode(&mut ours, &mut theirs);
		}
	}
	let mut ours = Decoder::new(&[0xff; 8]);
	let mut theirs = reference_dec::ec_dec_init(&[0xff; 8]);
	let op = Operation::Uint { value: 0, total: 257 };
	assert_eq!(op.decode(&mut ours, &mut theirs), 256);
	assert!(ours.has_error());
}

#[test]
fn patching_and_short_buffers_match_transpiled() {
	for prefix_bytes in [0, 1, 2] {
		for capacity in 0..=8 {
			let mut actual = [0xa5; 8];
			let mut expected = actual;
			let mut ours = Encoder::new(&mut actual[..capacity]);
			let mut theirs = reference_enc::ec_enc_init(&mut expected[..capacity]);
			let reserve = Operation::Binary { symbol: 0, bits: 3 };
			reserve.encode(&mut ours, &mut theirs);
			for _ in 0..prefix_bytes {
				Operation::Binary { symbol: 42, bits: 8 }.encode(&mut ours, &mut theirs);
			}
			ours.patch_initial_bits(5, 3);
			reference_enc::ec_enc_patch_initial_bits(&mut theirs, 5, 3);
			Operation::Raw { value: 0x3f, bits: 6 }.encode(&mut ours, &mut theirs);
			let result = ours.finish();
			reference_enc::ec_enc_done(&mut theirs);
			let failed = theirs.error != 0;
			assert_eq!(result.is_err(), failed);
			assert_eq!(actual, expected);
			if !failed {
				let mut decoder = Decoder::new(&actual[..capacity]);
				assert_eq!(decoder.decode_bin(3).index(), 5);
			}
		}
	}
	let mut buf = [0; 1];
	let mut encoder = Encoder::new(&mut buf);
	encoder.patch_initial_bits(1, 1);
	assert_eq!(encoder.finish(), Err(Error::InvalidState));
}

#[test]
fn icdf_assigns_division_remainder_to_the_first_symbol() {
	const TABLE: [u8; 3] = [128, 100, 0];
	let mut actual = [0; 4];
	let mut expected = actual;
	let mut ours = Encoder::new(&mut actual);
	let mut theirs = reference_enc::ec_enc_init(&mut expected);
	// A ternary symbol leaves a range that is not divisible by the table's total.
	Operation::Interval { symbol: 1, total: 3 }.encode(&mut ours, &mut theirs);
	ours.icdf(1, &TABLE, 7);
	reference_enc::ec_enc_icdf(&mut theirs, 1, &TABLE, 7);
	assert_eq!(ours.range(), theirs.rng);
	let encoded = ours.finish().unwrap();
	reference_enc::ec_enc_done(&mut theirs);
	assert_eq!(encoded, &expected);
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
