/// A raw byte sequence payload, written a field at a time.
#[derive(Default)]
pub(super) struct Rbsp {
	bytes: Vec<u8>,
	/// The partial byte, its bits filled from the top.
	current: u8,
	/// How many bits of `current` are filled.
	filled: u32,
}

impl Rbsp {
	pub(super) fn len(&self) -> u32 {
		self.bytes.len() as u32 * 8 + self.filled
	}

	/// Writes the low `count` bits of `value`, most significant first.
	pub(super) fn bits(&mut self, count: u32, value: u32) {
		debug_assert!(
			count <= 32 && (count == 32 || value >> count == 0),
			"{value} in {count} bits"
		);
		for bit in (0..count).rev() {
			self.flag(value >> bit & 1 == 1);
		}
	}

	pub(super) fn flag(&mut self, bit: bool) {
		self.current |= (bit as u8) << (7 - self.filled);
		self.filled += 1;
		if self.filled == 8 {
			self.bytes.push(self.current);
			self.current = 0;
			self.filled = 0;
		}
	}

	/// Writes `value` as an unsigned Exp-Golomb code, H.265 9.2.
	pub(super) fn ue(&mut self, value: u32) {
		let coded = u64::from(value) + 1;
		let length = 64 - coded.leading_zeros();
		self.bits(length - 1, 0);
		for bit in (0..length).rev() {
			self.flag(coded >> bit & 1 == 1);
		}
	}

	/// Writes `value` as a signed Exp-Golomb code, H.265 9.2.2.
	pub(super) fn se(&mut self, value: i32) {
		let mapped = match value > 0 {
			true => 2 * value.unsigned_abs() - 1,
			false => 2 * value.unsigned_abs(),
		};
		self.ue(mapped);
	}

	/// Writes `rbsp_trailing_bits`: a one, then zeros to the byte boundary.
	pub(super) fn trailing(&mut self) {
		self.flag(true);
		while self.filled != 0 {
			self.flag(false);
		}
	}

	pub(super) fn finish(self) -> Vec<u8> {
		debug_assert_eq!(self.filled, 0, "an RBSP ends on a byte boundary");
		self.bytes
	}
}
