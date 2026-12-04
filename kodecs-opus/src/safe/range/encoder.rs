use std::ops::Range;

use super::{ilog, low_mask, State, CODE_BOTTOM, CODE_SHIFT, CODE_TOP, MAX_RAW_BITS, SYMBOL_BITS, UINT_BITS};
use crate::Error;

/// The largest frame a checkpoint saves, the most an Opus frame codes.
const MAX_CHECKPOINT_BYTES: usize = 1275;

/// Writes range-coded symbols from the front and raw bits from the back of a frame.
pub(crate) struct Encoder<'a> {
	buf: &'a mut [u8],
	front: usize,
	back: usize,
	raw: u32,
	raw_bits: u32,
	state: State,
	/// The low end of the current coding interval.
	value: u32,
	pending_byte: Option<u8>,
	pending_ffs: usize,
	error: Option<Error>,
}

/// An encoder's position and the bytes it had written, to rewind to after a trial encode.
pub(crate) struct Checkpoint {
	front: usize,
	back: usize,
	raw: u32,
	raw_bits: u32,
	state: State,
	value: u32,
	pending_byte: Option<u8>,
	pending_ffs: usize,
	error: Option<Error>,
	/// The frame's written bytes, at their own offsets.
	bytes: [u8; MAX_CHECKPOINT_BYTES],
}

impl<'a> Encoder<'a> {
	/// Start encoding into the given frame buffer.
	pub(crate) fn new(buf: &'a mut [u8]) -> Self {
		#[cfg(feature = "ent-dump")]
		eprintln!("ec_enc_init()");
		Self {
			back: buf.len(),
			buf,
			front: 0,
			raw: 0,
			raw_bits: 0,
			state: State {
				width: CODE_TOP,
				whole_bits: u32::BITS + 1,
			},
			value: 0,
			pending_byte: None,
			pending_ffs: 0,
			error: None,
		}
	}

	fn write_front(&mut self, byte: u8) {
		#[cfg(feature = "ent-dump")]
		eprintln!("ec_write_byte(0x{byte:x} @ 0x{:x})", self.front);
		if self.front == self.back {
			self.error.get_or_insert(Error::BufferTooSmall);
			return;
		}
		self.buf[self.front] = byte;
		self.front += 1;
	}

	fn write_back(&mut self, byte: u8) {
		#[cfg(feature = "ent-dump")]
		eprintln!("ec_write_byte_at_end(0x{byte:x} @ 0x{:x})", self.buf.len() - self.back);
		if self.front == self.back {
			self.error.get_or_insert(Error::BufferTooSmall);
			return;
		}
		self.back -= 1;
		self.buf[self.back] = byte;
	}

	fn carry_out(&mut self, symbol: u32) {
		if symbol == u32::from(u8::MAX) {
			self.pending_ffs += 1;
			return;
		}
		// A run of 0xff bytes has to wait for the next symbol's carry bit.
		let carry = (symbol >> SYMBOL_BITS) as u8;
		if let Some(byte) = self.pending_byte.replace(symbol as u8) {
			self.write_front(byte.wrapping_add(carry));
		}
		let byte = u8::MAX.wrapping_add(carry);
		for _ in 0..std::mem::take(&mut self.pending_ffs) {
			self.write_front(byte);
		}
	}

	fn normalize(&mut self) {
		while self.state.width <= CODE_BOTTOM {
			self.carry_out(self.value >> CODE_SHIFT);
			self.value = (self.value << SYMBOL_BITS) & (CODE_TOP - 1);
			self.state.rescale();
		}
	}

	/// Encode a symbol with the given cumulative frequency bounds and total.
	pub(crate) fn encode(&mut self, bounds: Range<u32>, total: u32) {
		#[cfg(feature = "ent-dump")]
		eprintln!("ec_encode({}, {}, {total})", bounds.start, bounds.end);
		assert!(bounds.start < bounds.end && bounds.end <= total);
		let unit = self.state.width / total;
		assert_ne!(unit, 0, "frequency total exceeds the coding interval");
		if bounds.start > 0 {
			self.value += self.state.width - unit * (total - bounds.start);
			self.state.width = unit * (bounds.end - bounds.start);
		} else {
			self.state.width -= unit * (total - bounds.end);
		}
		self.normalize();
	}

	/// Encode a symbol in a distribution with a power-of-two total frequency.
	pub(crate) fn encode_bin(&mut self, bounds: Range<u32>, bits: u32) {
		#[cfg(feature = "ent-dump")]
		eprintln!("ec_encode_bin({}, {}, {bits})", bounds.start, bounds.end);
		assert!(bits < u32::BITS);
		let total = 1 << bits;
		assert!(bounds.start < bounds.end && bounds.end <= total);
		let unit = self.state.width >> bits;
		if bounds.start > 0 {
			self.value += self.state.width - unit * (total - bounds.start);
			self.state.width = unit * (bounds.end - bounds.start);
		} else {
			self.state.width -= unit * (total - bounds.end);
		}
		self.normalize();
	}

	/// Encode a bit whose probability of being set is 2 to the power of `-logp`.
	pub(crate) fn bit_logp(&mut self, bit: bool, logp: u32) {
		#[cfg(feature = "ent-dump")]
		eprintln!("ec_enc_bit_logp({}, {logp})", u8::from(bit));
		assert!(logp < u32::BITS);
		let split = self.state.width >> logp;
		self.state.width -= split;
		if bit {
			self.value += self.state.width;
			self.state.width = split;
		}
		self.normalize();
	}

	/// Encode from a descending inverse CDF ending in zero, in units of 2 to the power of `-bits`.
	pub(crate) fn icdf<T: Copy + Into<u32>>(&mut self, index: usize, table: &[T], bits: u32) {
		#[cfg(feature = "ent-dump")]
		eprintln!(
			"ec_enc_icdf({index}, {:?}, {bits})",
			table[..=index].iter().map(|&v| v.into()).collect::<Vec<u32>>()
		);
		assert!(bits < u32::BITS);
		let unit = self.state.width >> bits;
		assert_ne!(unit, 0, "table precision exceeds the coding interval");
		let lower = table[index].into();
		// Only symbol zero gets the remainder from dividing the range by the total.
		if index == 0 {
			self.state.width -= unit * lower;
		} else {
			let upper = table[index - 1].into();
			self.value += self.state.width - unit * upper;
			self.state.width = unit * (upper - lower);
		}
		self.normalize();
	}

	/// Encode a uniform integer below `total`.
	pub(crate) fn uint(&mut self, value: u32, total: u32) {
		#[cfg(feature = "ent-dump")]
		eprintln!("ec_enc_uint({value}, {total})");
		assert!(total > 1 && value < total);
		let raw_bits = ilog(total - 1).saturating_sub(UINT_BITS);
		let high = value >> raw_bits;
		self.encode(high..high + 1, ((total - 1) >> raw_bits) + 1);
		if raw_bits > 0 {
			self.bits(value & low_mask(raw_bits), raw_bits);
		}
	}

	/// Encode between 1 and 25 raw bits at the back of the frame, low bit first.
	pub(crate) fn bits(&mut self, value: u32, count: u32) {
		#[cfg(feature = "ent-dump")]
		eprintln!("ec_enc_bits({value}, {count})");
		assert!((1..=MAX_RAW_BITS).contains(&count) && value <= low_mask(count));
		if self.raw_bits + count > u32::BITS {
			while self.raw_bits >= SYMBOL_BITS {
				self.write_back(self.raw as u8);
				self.raw >>= SYMBOL_BITS;
				self.raw_bits -= SYMBOL_BITS;
			}
		}
		self.raw |= value << self.raw_bits;
		self.raw_bits += count;
		self.state.whole_bits += count;
	}

	/// Overwrite leading bits reserved with a uniform distribution.
	pub(crate) fn patch_initial_bits(&mut self, value: u8, bits: u32) {
		#[cfg(feature = "ent-dump")]
		eprintln!("ec_enc_patch_initial_bits({value}, {bits})");
		let value = u32::from(value);
		assert!(bits <= SYMBOL_BITS && value <= low_mask(bits));
		let shift = SYMBOL_BITS - bits;
		let mask = low_mask(bits) << shift;
		let value = value << shift;
		if self.front > 0 {
			self.buf[0] = (self.buf[0] & !(mask as u8)) | value as u8;
		} else if let Some(byte) = &mut self.pending_byte {
			*byte = (*byte & !(mask as u8)) | value as u8;
		} else if self.state.width <= CODE_TOP >> bits {
			self.value = (self.value & !(mask << CODE_SHIFT)) | (value << CODE_SHIFT);
		} else {
			self.error.get_or_insert(Error::InvalidState);
		}
	}

	/// Shorten the frame buffer, moving any flushed raw bytes to the new end.
	pub(crate) fn shrink(&mut self, len: usize) {
		#[cfg(feature = "ent-dump")]
		eprintln!("ec_enc_shrink({len})");
		let raw_bytes = self.buf.len() - self.back;
		assert!(len >= self.front + raw_bytes && len <= self.buf.len());
		self.buf.copy_within(self.back.., len - raw_bytes);
		self.buf = &mut std::mem::take(&mut self.buf)[..len];
		self.back = len - raw_bytes;
	}

	/// Count every bit of the frame as used, as when it codes silence.
	pub(crate) fn skip_to_end(&mut self) {
		self.state.whole_bits += 8 * self.buf.len() as u32 - self.tell();
	}

	/// Save the position and written bytes, for frames up to 1275 bytes.
	pub(crate) fn checkpoint(&self) -> Checkpoint {
		let len = self.buf.len();
		assert!(len <= MAX_CHECKPOINT_BYTES, "a {len} byte frame exceeds a checkpoint");
		let mut bytes = [0; MAX_CHECKPOINT_BYTES];
		bytes[..self.front].copy_from_slice(&self.buf[..self.front]);
		bytes[self.back..len].copy_from_slice(&self.buf[self.back..]);
		Checkpoint {
			front: self.front,
			back: self.back,
			raw: self.raw,
			raw_bits: self.raw_bits,
			state: self.state,
			value: self.value,
			pending_byte: self.pending_byte,
			pending_ffs: self.pending_ffs,
			error: self.error,
			bytes,
		}
	}

	/// Rewind to `checkpoint`, taken from this encoder at its current length.
	pub(crate) fn restore(&mut self, checkpoint: &Checkpoint) {
		let len = self.buf.len();
		let Checkpoint { front, back, .. } = *checkpoint;
		assert!(front <= back && back <= len, "checkpoint from another frame");
		self.buf[..front].copy_from_slice(&checkpoint.bytes[..front]);
		self.buf[back..].copy_from_slice(&checkpoint.bytes[back..len]);
		self.front = front;
		self.back = back;
		self.raw = checkpoint.raw;
		self.raw_bits = checkpoint.raw_bits;
		self.state = checkpoint.state;
		self.value = checkpoint.value;
		self.pending_byte = checkpoint.pending_byte;
		self.pending_ffs = checkpoint.pending_ffs;
		self.error = checkpoint.error;
	}

	/// The frame size in bytes.
	pub(crate) fn len(&self) -> usize {
		self.buf.len()
	}

	/// The number of range bytes already written at the front.
	pub(crate) fn range_bytes(&self) -> usize {
		self.front
	}

	/// The current range width, reported as the final range after encoding.
	pub(crate) fn range(&self) -> u32 {
		self.state.width
	}

	/// Bits used so far, rounded up.
	pub(crate) fn tell(&self) -> u32 {
		self.state.tell()
	}

	/// Bits used so far in eighth-bit units, rounded up.
	pub(crate) fn tell_frac(&self) -> u32 {
		self.state.tell_frac()
	}

	/// Flush both ends of the range coder and return the encoded frame.
	pub(crate) fn finish(mut self) -> Result<&'a mut [u8], Error> {
		// Choose the shortest prefix wholly contained in the coding interval.
		let mut bits = u32::BITS - ilog(self.state.width);
		let mut mask = (CODE_TOP - 1) >> bits;
		let mut end = (self.value + mask) & !mask;
		if (end | mask) >= self.value + self.state.width {
			bits += 1;
			mask >>= 1;
			end = (self.value + mask) & !mask;
		}
		for _ in (0..bits).step_by(SYMBOL_BITS as usize) {
			self.carry_out(end >> CODE_SHIFT);
			end = (end << SYMBOL_BITS) & (CODE_TOP - 1);
		}
		if self.pending_byte.is_some() || self.pending_ffs > 0 {
			self.carry_out(0);
		}
		while self.raw_bits >= SYMBOL_BITS {
			self.write_back(self.raw as u8);
			self.raw >>= SYMBOL_BITS;
			self.raw_bits -= SYMBOL_BITS;
		}

		if let Some(error) = self.error {
			return Err(error);
		}
		self.buf[self.front..self.back].fill(0);
		if self.raw_bits > 0 {
			let last = self.back.checked_sub(1).ok_or(Error::BufferTooSmall)?;
			let spare_bits = bits.next_multiple_of(SYMBOL_BITS) - bits;
			// Raw bits can share the last range byte, up to the unused bits in that byte.
			if self.front == self.back && self.raw_bits > spare_bits {
				self.buf[last] |= (self.raw & low_mask(spare_bits)) as u8;
				return Err(Error::BufferTooSmall);
			}
			self.buf[last] |= self.raw as u8;
		}
		#[cfg(feature = "ent-dump")]
		eprintln!("ec_enc_done(): {}", hex::encode(&*self.buf));
		Ok(self.buf)
	}
}
