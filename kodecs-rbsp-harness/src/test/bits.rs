use super::{Random, bytes, rounds, units::naive_unescape};
use crate::{BitReader, Error, escape};

/// Each bit on its own, as the specifications write them.
struct Model {
	/// What the reader may read.
	bits: Vec<bool>,
	/// Those, and then the stop bit and the padding that it may not.
	whole: Vec<bool>,
	valid: bool,
	at: usize,
}

fn bits(bytes: &[u8]) -> Vec<bool> {
	bytes
		.iter()
		.flat_map(|byte| (0..8).rev().map(move |i| byte >> i & 1 == 1))
		.collect()
}

impl Model {
	fn new(rbsp: &[u8], valid: bool) -> Self {
		let bits = bits(rbsp);
		Self {
			whole: bits.clone(),
			bits,
			valid,
			at: 0,
		}
	}

	/// `None` without a stop bit.
	fn before_stop(rbsp: &[u8], valid: bool) -> Option<Self> {
		let mut it = Self::new(rbsp, valid);
		it.bits.truncate(it.whole.iter().rposition(|&bit| bit)?);
		Some(it)
	}

	fn flag(&mut self) -> Result<bool, Error> {
		let bit = *self.bits.get(self.at).ok_or(Error::Eof)?;
		self.at += 1;
		Ok(bit)
	}

	fn skip(&mut self, count: usize) -> Result<(), Error> {
		if count > self.bits.len() - self.at {
			return Err(Error::Eof);
		}
		self.at += count;
		Ok(())
	}

	/// 9.1, and nothing is read on an error.
	fn code(&mut self) -> Result<u32, Error> {
		let start = self.at;
		let mut read = || {
			let mut zeros = 0;
			while !self.flag()? {
				zeros += 1;
				if zeros == 32 {
					return Err(Error::Golomb);
				}
			}
			let mut suffix = 0u64;
			for _ in 0..zeros {
				suffix = suffix << 1 | u64::from(self.flag()?);
			}
			Ok(((1u64 << zeros) - 1 + suffix) as u32)
		};
		let result = read();
		if result.is_err() {
			self.at = start;
		}
		result
	}

	fn signed_code(&mut self) -> Result<i32, Error> {
		let code = i64::from(self.code()?);
		Ok((if code % 2 == 1 { (code + 1) / 2 } else { -(code / 2) }) as i32)
	}

	fn peek16(&self) -> u32 {
		(self.at..self.at + 16).fold(0, |word, i| word << 1 | u32::from(self.bits.get(i) == Some(&true)))
	}

	fn has_more(&self) -> bool {
		self.bits.iter().skip(self.at + 1).any(|&bit| bit)
	}

	fn finish(&self) -> Result<(), Error> {
		match self.bits.get(self.at) {
			None => Err(Error::Eof),
			Some(false) => Err(Error::NoStopBit),
			Some(true) if (self.at + 1).next_multiple_of(8) > self.bits.len() => Err(Error::Eof),
			Some(true) if self.has_more() => Err(Error::Trailing),
			Some(true) => Ok(()),
		}
	}

	fn finish_extension(&self) -> Result<(), Error> {
		if self.valid && self.whole[self.at..].contains(&true) {
			Ok(())
		} else {
			Err(Error::NoStopBit)
		}
	}

	fn compare(&self, reader: &BitReader<'_>, data: &[u8]) {
		let context = || format!("{data:x?} at {}", self.at);
		assert_eq!(reader.position() as usize, self.at, "{}", context());
		assert_eq!(reader.has_bits(), self.at < self.bits.len(), "{}", context());
		assert_eq!(reader.valid(), self.valid, "{}", context());
		assert_eq!(reader.is_aligned(), self.at.is_multiple_of(8), "{}", context());
		assert_eq!(reader.peek16(), self.peek16(), "{}", context());
		assert_eq!(reader.has_more(), self.has_more(), "{}", context());
		assert_eq!(reader.finish(), self.finish(), "{}", context());
		assert_eq!(reader.finish_extension(), self.finish_extension(), "{}", context());
	}

	/// Compares both at each position that a random script of reads gets to.
	fn run(mut self, mut reader: BitReader<'_>, data: &[u8], random: &mut Random) {
		loop {
			self.compare(&reader, data);
			let context = || format!("{data:x?}");
			match random.below(8) {
				0 => assert_eq!(reader.code(), self.code(), "{}", context()),
				1 => assert_eq!(reader.signed_code(), self.signed_code(), "{}", context()),
				2 => {
					let count = random.below(40);
					assert_eq!(reader.skip(count as u32), self.skip(count as usize), "{}", context());
				}
				_ => {
					let bit = self.flag();
					assert_eq!(reader.flag(), bit, "{}", context());
					if bit.is_err() {
						break;
					}
				}
			}
		}
		self.compare(&reader, data);
	}
}

/// The same bits for the same unit, whether its escapes are still there or not.
#[test]
fn matches_the_model() {
	let mut random = Random(2);
	for round in 0..rounds(20_000) {
		let rbsp = bytes(&mut random, round, 40);
		let mut ebsp = Vec::new();
		escape(&rbsp, &mut ebsp).unwrap();
		let limit = ebsp.len() + random.below(2) as usize;

		Model::new(&rbsp, true).run(BitReader::new(&rbsp).unwrap(), &rbsp, &mut random);
		Model::new(&rbsp, true).run(BitReader::ebsp(&ebsp).unwrap(), &ebsp, &mut random);

		let Some(model) = Model::before_stop(&rbsp, true) else {
			assert_eq!(BitReader::before_stop(&rbsp).err(), Some(Error::NoStopBit));
			assert_eq!(BitReader::ebsp_before_stop(&ebsp, limit).err(), Some(Error::NoStopBit));
			continue;
		};
		model.run(BitReader::before_stop(&rbsp).unwrap(), &rbsp, &mut random);
		Model::before_stop(&rbsp, true).unwrap().run(
			BitReader::ebsp_before_stop(&ebsp, limit).unwrap(),
			&ebsp,
			&mut random,
		);
	}
}

/// Bytes that no encoder escaped, so that most have a forbidden sequence somewhere.
#[test]
fn damaged_units_match_the_model() {
	let mut random = Random(3);
	for round in 0..rounds(50_000) {
		let data = bytes(&mut random, round, 12);
		let (rbsp, valid) = naive_unescape(&data);
		Model::new(&rbsp, valid).run(BitReader::ebsp(&data).unwrap(), &data, &mut random);

		let Ok(reader) = BitReader::ebsp_before_stop(&data, data.len()) else {
			assert!(!valid || Model::before_stop(&rbsp, valid).is_none(), "{data:x?}");
			continue;
		};
		assert_eq!(reader.valid(), valid, "{data:x?}");
		if valid {
			Model::before_stop(&rbsp, valid)
				.unwrap()
				.run(reader, &data, &mut random);
		}
	}
}

/// Zeros after the stop bit, escaped or not: they don't change the bits before it, only whether the unit is valid.
#[test]
fn damaged_padding_keeps_the_bits() {
	let mut random = Random(10);
	let mut damaged = 0;
	for round in 0..rounds(20_000) {
		let mut rbsp = bytes(&mut random, round, 20).into_vec();
		rbsp.push(1 + random.below(255) as u8);
		let mut unit = Vec::new();
		escape(&rbsp, &mut unit).unwrap();
		let limit = random.below(unit.len() as u64 + 8) as usize;
		let expected = read(BitReader::ebsp_before_stop(&unit, limit).unwrap());
		for _ in 0..random.below(5) {
			unit.extend([&[0][..], &[0, 0, 3]][random.below(2) as usize]);
		}
		let (_, valid) = naive_unescape(&unit);
		let reader = BitReader::ebsp_before_stop(&unit, limit).unwrap();
		assert_eq!(reader.valid(), valid, "{unit:x?} {limit}");
		assert_eq!(read(reader), expected, "{unit:x?} {limit}");
		damaged += usize::from(!valid);
	}
	assert!(damaged > 0);
}

fn read(mut reader: BitReader<'_>) -> Vec<bool> {
	std::iter::from_fn(|| reader.flag().ok()).collect()
}

/// A prefix reads the unit's first bits, and the stop bit past it is never looked for in it.
#[test]
fn a_prefix_reads_the_first_bits() {
	let mut random = Random(4);
	for round in 0..rounds(20_000) {
		let rbsp = bytes(&mut random, round, 40);
		let mut ebsp = Vec::new();
		escape(&rbsp, &mut ebsp).unwrap();
		let Ok(whole) = BitReader::ebsp_before_stop(&ebsp, usize::MAX) else {
			continue;
		};
		let whole = read(whole);
		let limit = random.below(ebsp.len() as u64 + 1) as usize;
		let prefix = read(BitReader::ebsp_before_stop(&ebsp, limit).unwrap());
		assert!(whole.starts_with(&prefix), "{ebsp:x?} {limit}");
		let logical = bits(&naive_unescape(&ebsp[..limit]).0).len();
		assert_eq!(prefix.len(), logical.min(whole.len()), "{ebsp:x?} {limit}");
	}
}

/// The bytes that were read, with the escapes among them.
#[test]
fn read_bytes_unescape_to_what_was_read() {
	let mut random = Random(5);
	for round in 0..rounds(5_000) {
		let rbsp = bytes(&mut random, round, 24);
		let mut ebsp = Vec::new();
		escape(&rbsp, &mut ebsp).unwrap();
		let mut plain = BitReader::new(&rbsp).unwrap();
		let mut escaped = BitReader::ebsp(&ebsp).unwrap();
		loop {
			let count = plain.position().div_ceil(8) as usize;
			assert_eq!(plain.read_bytes(), &rbsp[..count]);
			assert!(ebsp.starts_with(escaped.read_bytes()));
			assert_eq!(naive_unescape(escaped.read_bytes()).0, &rbsp[..count], "{ebsp:x?}");
			let step = 1 + random.below(20) as u32;
			if plain.skip(step).is_err() {
				assert_eq!(escaped.skip(step), Err(Error::Eof));
				break;
			}
			escaped.skip(step).unwrap();
		}
	}
}

/// The stop bit and what follows it aren't the reader's, escaped or not.
#[test]
fn peek16_hides_the_stop_bit() {
	for reader in [
		BitReader::before_stop(&[0xa5, 0xff]),
		BitReader::ebsp_before_stop(&[0xa5, 0xff], 2),
	] {
		let mut reader = reader.unwrap();
		assert_eq!(reader.peek16(), 0xa5fe);
		reader.skip(8).unwrap();
		assert_eq!(reader.peek16(), 0xfe00);
		reader.skip(7).unwrap();
		assert_eq!(reader.peek16(), 0);
	}
}

#[test]
fn has_more_stops_at_the_end() {
	// The stop bit in the next bit's byte, in the one after, and after an escape.
	for (rbsp, ebsp, more) in [
		(&[0x88][..], &[0x88][..], false),
		(&[0x80, 0x80], &[0x80, 0x80], false),
		(&[0x80, 0x40], &[0x80, 0x40], false),
		(&[0x80, 0xc0], &[0x80, 0xc0], true),
		(&[0x80, 0, 0, 1], &[0x80, 0, 0, 3, 1], false),
		(&[0x80, 0, 0, 3], &[0x80, 0, 0, 3, 3], true),
	] {
		for reader in [
			BitReader::before_stop(rbsp),
			BitReader::ebsp_before_stop(ebsp, usize::MAX),
		] {
			let reader = reader.unwrap();
			assert_eq!(reader.has_more(), more, "{ebsp:x?}");
			// The stop bit still ends an extension of any length.
			assert_eq!(reader.finish_extension(), Ok(()), "{ebsp:x?}");
		}
	}
}

/// 7.4.1 allows `cabac_zero_word`s after the stop bit only with their escapes.
#[test]
fn padding_needs_its_escapes() {
	for (data, valid) in [
		(&[0x80][..], true),
		(&[0x80, 0, 0], true),
		(&[0x80, 0, 0, 3], true),
		(&[0x80, 0, 0, 3, 0, 0, 3], true),
		(&[0x80, 0, 0, 3, 0, 0], true),
		(&[0x80, 0, 0, 0], false),
		(&[0x80, 0, 0, 0, 3], false),
		(&[0x80, 0, 0, 0, 3, 0, 0, 3], false),
		(&[0x80, 0, 0, 3, 0, 0, 0], false),
		(&[0x80, 0, 0, 3, 0, 0, 0, 3], false),
	] {
		// The padding counts even where the prefix ends before it.
		for limit in [0, 1, data.len()] {
			let reader = BitReader::ebsp_before_stop(data, limit).unwrap();
			assert_eq!(reader.valid(), valid, "{data:x?} {limit}");
			assert!(!reader.has_more());
			assert_eq!(read(reader), [false; 0]);
		}
	}
	// No padding at all, but a forbidden sequence before or in the stop bit's byte.
	for data in [&[0, 0, 1][..], &[0, 0, 2], &[0, 0, 0, 0x80], &[0, 0, 3, 4]] {
		assert!(
			!BitReader::ebsp_before_stop(data, usize::MAX).unwrap().valid(),
			"{data:x?}"
		);
	}
	for data in [&[][..], &[0], &[0, 0, 3], &[0, 0, 0, 3]] {
		assert_eq!(
			BitReader::ebsp_before_stop(data, usize::MAX).err(),
			Some(Error::NoStopBit),
			"{data:x?}"
		);
	}
}
