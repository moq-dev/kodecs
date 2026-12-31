//! The RBSP bit reader (7.2): fixed-length and Exp-Golomb codes (9.1), and emulation
//! prevention removal (7.4.1).

use std::alloc::{Layout, handle_alloc_error};

/// Why a NAL unit failed to parse.
pub use crate::api::Error;

impl std::fmt::Display for Error {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		let message = match self {
			Self::Eof => "the RBSP ended early",
			Self::NoStopBit => "no rbsp_stop_one_bit",
			Self::Golomb => "Exp-Golomb code too long",
			Self::Range => "a syntax element is out of range",
			Self::Budget => "the NAL unit exceeds the byte budget",
			Self::Level => "the stream exceeds its level's limits",
			Self::Unsupported => "unsupported H.264 feature",
			Self::Missing => "missing parameter set",
			Self::Reference => "missing or excess reference picture",
			Self::Incomplete => "a picture's slices are missing or out of order",
			Self::Order => "a picture would be output out of order",
			Self::MaxLevel => "the stream's level is above the configured maximum",
			Self::NoStartCode => "an access unit opens with no Annex B start code",
			Self::SecondPicture => "an access unit holds a second picture",
			Self::OutOfMemory => "out of memory",
		};
		f.write_str(message)
	}
}

impl std::error::Error for Error {}

/// Reads bits from a payload after emulation prevention has been removed.
///
/// The state machine is generated from the proven `rbsp` reader.
pub struct BitReader<'a> {
	inner: crate::api::Reader<'a>,
}

impl std::fmt::Debug for BitReader<'_> {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("BitReader")
			.field("position", &self.position())
			.field("more_data", &self.more_data())
			.finish()
	}
}

impl<'a> BitReader<'a> {
	/// Borrows the proven Rattle reader used by the decoder cores.
	#[cfg(all(any(test, feature = "internals"), feature = "decode"))]
	pub(crate) fn rattle(&mut self) -> &mut crate::api::Reader<'a> {
		&mut self.inner
	}

	/// Reads a length-delimited payload, including its last bit (e.g. an SEI message).
	pub fn new(data: &'a [u8]) -> Result<Self, Error> {
		let inner = crate::api::Reader::new(data)?;
		Ok(Self { inner })
	}

	/// Skips `count` bits. A truncated field leaves the cursor in place.
	pub fn skip_bits(&mut self, count: usize) -> Result<(), Error> {
		let count = u32::try_from(count).map_err(|_| Error::Eof)?;
		self.inner.skip(count)?;
		Ok(())
	}

	/// Reads `rbsp`, refusing one without a stop bit. Only a slice's RBSP, which `HeaderReader` reads,
	/// may end in zero bytes.
	#[cfg(test)]
	pub(crate) fn rbsp(rbsp: &'a [u8]) -> Result<Self, Error> {
		if rbsp.last() == Some(&0) {
			return Err(Error::Range);
		}
		let inner = crate::api::Reader::before_stop(rbsp)?;
		let reader = Self { inner };
		Ok(reader)
	}

	/// Whether syntax remains before the trailing bits (`more_rbsp_data()`, 7.2).
	pub fn more_data(&self) -> bool {
		self.inner.has_bits()
	}

	/// Whether the reader sits on a byte boundary (`byte_aligned()`, 7.2).
	pub fn byte_aligned(&self) -> bool {
		self.inner.is_aligned()
	}

	/// Number of RBSP bits consumed.
	pub fn position(&self) -> usize {
		self.inner.position() as usize
	}

	/// Reads one bit.
	pub fn read_bit(&mut self) -> Result<bool, Error> {
		let bit = self.inner.flag()?;
		Ok(bit)
	}

	/// Reads one bit, using the Rattle reader's native name.
	pub fn flag(&mut self) -> Result<bool, Error> {
		self.read_bit()
	}

	/// Reads `u(n)`, an `n`-bit unsigned integer, most significant bit first.
	pub fn read_bits(&mut self, n: u32) -> Result<u32, Error> {
		let value = self.inner.bits(n)?;
		Ok(value)
	}

	/// The next `n` bits, up to 16, without consuming them. Bits past the stop bit read as zeros.
	#[cfg(all(test, feature = "decode"))]
	#[inline(always)]
	pub(crate) fn peek_bits(&self, n: u32) -> u32 {
		assert!(n <= 16, "lookahead is limited to the reader's 16-bit window");
		self.inner.peek16() >> (16 - n)
	}

	/// Reads `ue(v)`, an unsigned Exp-Golomb code, up to the 32-bit range (9.1).
	pub fn read_ue(&mut self) -> Result<u32, Error> {
		let value = self.inner.code()?;
		Ok(value)
	}

	/// Reads `ue(v)`, refusing a value over `max`.
	pub fn read_ue_max(&mut self, max: u32) -> Result<u32, Error> {
		let value = self.inner.upto(max)?;
		Ok(value)
	}

	/// Reads `se(v)`, a signed Exp-Golomb code (9.1.1).
	pub fn read_se(&mut self) -> Result<i32, Error> {
		let value = self.inner.signed_code()?;
		Ok(value)
	}

	/// Reads `se(v)`, refusing a value outside `min..=max`.
	pub fn read_se_bounded(&mut self, min: i32, max: i32) -> Result<i32, Error> {
		let value = self.inner.signed(min, max)?;
		Ok(value)
	}
}

/// Removes emulation prevention bytes as [`unescape`] does, stopping at the first damaged sequence.
/// Without memory for them it returns no bytes and [`Error::OutOfMemory`].
pub fn unescape_prefix(ebsp: &[u8]) -> (Vec<u8>, Result<(), Error>) {
	match crate::api::unescape_prefix(ebsp) {
		Ok((out, whole)) => (out, whole.then_some(()).ok_or(Error::Range)),
		Err(error) => (Vec::new(), Err(error)),
	}
}

/// Removes emulation prevention bytes (7.4.1).
pub fn unescape(ebsp: &[u8], max_bytes: usize) -> Result<Vec<u8>, Error> {
	if ebsp.len() > max_bytes {
		return Err(Error::Budget);
	}
	crate::api::unescape(ebsp, max_bytes)
}

/// Appends an RBSP to `out` with emulation prevention (7.4.1). Without memory for it, this ends as
/// growing any [`Vec`] does, in [`handle_alloc_error`].
pub fn escape(rbsp: &[u8], out: &mut Vec<u8>) {
	if crate::api::escape(rbsp, out).is_err() {
		out_of_memory(rbsp.len());
	}
}

/// Ends an infallible call that found no memory for about `bytes`, as the standard library's do.
pub(super) fn out_of_memory(bytes: usize) -> ! {
	handle_alloc_error(Layout::array::<u8>(bytes).unwrap_or(Layout::new::<u8>()))
}

#[cfg(test)]
#[test]
fn escape_matches_counting_zeros() {
	let mut rng = crate::rng::Rng::new(3);
	for len in 0..400 {
		// Mostly zeros and small values, with a few runs of others.
		let few = len % 4 + 1;
		let rbsp: Vec<u8> = (0..len)
			.map(|_| {
				if rng.below(8) < few {
					rng.below(5) as u8
				} else {
					rng.next() as u8
				}
			})
			.collect();
		let mut want = vec![9, 0, 0];
		let mut zeros = 0;
		for &byte in &rbsp {
			if zeros == 2 && byte <= 3 {
				want.push(3);
				zeros = 0;
			}
			want.push(byte);
			zeros = if byte == 0 { zeros + 1 } else { 0 };
		}
		if zeros == 2 {
			want.push(3);
		}
		let mut got = vec![9, 0, 0];
		escape(&rbsp, &mut got);
		assert_eq!(got, want, "{rbsp:?}");
	}
}

#[cfg(all(test, feature = "decode"))]
#[test]
fn cavlc_lookahead_at_every_alignment_and_stop_bit() {
	for end in 0..48 {
		let mut bytes = [0x97, 0x2e, 0x45, 0xc3, 0xa4, 0x5b];
		let stop = 0x80 >> (end % 8);
		bytes[end / 8] = (bytes[end / 8] & !(stop - 1)) | stop;
		let mut reader = BitReader::rbsp(&bytes[..=end / 8]).unwrap();
		for pos in 0..=end {
			let mut reference = BitReader::rbsp(&bytes[..=end / 8]).unwrap();
			reference.skip_bits(pos).unwrap();
			let expected = (0..16).fold(0u32, |value, _| {
				(value << 1) | u32::from(reference.read_bit().unwrap_or(false))
			});
			assert_eq!(reader.peek_bits(16), expected, "pos={pos}, end={end}");
			assert_eq!(reader.position(), pos);
			if pos < end {
				reader.skip_bits(1).unwrap();
			}
		}
	}
}
