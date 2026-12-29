//! The RBSP bit reader (7.2): fixed-length and Exp-Golomb codes (9.1), and emulation
//! prevention removal (7.4.1).

#[cfg(verus_keep_ghost)]
use vstd::arithmetic::power2::pow2;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// Why a NAL unit failed to parse.
pub use crate::api::Error;

#[cfg(not(verus_keep_ghost))]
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
		};
		f.write_str(message)
	}
}

#[cfg(not(verus_keep_ghost))]
impl std::error::Error for Error {}

/// Reads bits from a payload after emulation prevention has been removed.
///
/// The state machine is generated from the proven `rbsp` reader. The fields kept under Verus
/// retain the existing cursor contracts for the handwritten decoder callers.
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct BitReader<'a> {
	inner: crate::api::Reader<'a>,
	#[cfg(verus_keep_ghost)]
	data: &'a [u8],
	#[cfg(verus_keep_ghost)]
	pos: usize,
	#[cfg(verus_keep_ghost)]
	end: usize,
}

#[cfg(not(verus_keep_ghost))]
impl std::fmt::Debug for BitReader<'_> {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("BitReader")
			.field("position", &self.position())
			.field("more_data", &self.more_data())
			.finish()
	}
}

#[cfg(verus_keep_ghost)]
verus! {
impl<'a> BitReader<'a> {
	/// The reader's invariant: it never points past its data.
	pub closed spec fn wf(&self) -> bool {
		self.pos <= self.end && self.end <= self.data.len() * 8 && self.data.len() <= usize::MAX / 8
	}

	/// The number of bits left before the stop bit.
	pub closed spec fn remaining(&self) -> nat {
		(self.end - self.pos) as nat
	}
}
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl<'a> BitReader<'a> {
	/// Reads a length-delimited payload, including its last bit (e.g. an SEI message).
	#[cfg_attr(verus_keep_ghost, verifier::external_body)]
	#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r matches Ok(reader) ==> reader.wf(),))]
	pub fn new(data: &'a [u8]) -> Result<Self, Error> {
		let inner = crate::api::Reader::new(data)?;
		Ok(Self {
			inner,
			#[cfg(verus_keep_ghost)]
			data,
			#[cfg(verus_keep_ghost)]
			pos: 0,
			#[cfg(verus_keep_ghost)]
			end: data.len() * 8,
		})
	}

	/// Skips `count` bits. A truncated field leaves the cursor in place.
	#[cfg_attr(verus_keep_ghost, verifier::external_body)]
	#[cfg_attr(verus_keep_ghost, verus_spec(requires old(self).wf(), ensures final(self).wf(),))]
	pub fn skip_bits(&mut self, count: usize) -> Result<(), Error> {
		let count = u32::try_from(count).map_err(|_| Error::Eof)?;
		self.inner.skip(count)?;
		#[cfg(verus_keep_ghost)]
		{
			self.pos = self.inner.position() as usize;
		}
		Ok(())
	}

	/// Reads `rbsp`, refusing one without a stop bit. Only a slice's RBSP, which `HeaderReader` reads,
	/// may end in zero bytes.
	#[cfg(test)]
	#[cfg_attr(verus_keep_ghost, verifier::external_body)]
	#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r matches Ok(reader) ==> reader.wf(),))]
	pub(crate) fn rbsp(rbsp: &'a [u8]) -> Result<Self, Error> {
		if rbsp.last() == Some(&0) {
			return Err(Error::Range);
		}
		let inner = crate::api::Reader::before_stop(rbsp)?;
		#[cfg(verus_keep_ghost)]
		let end = inner.position() as usize + (inner.has_bits() as usize);
		let reader = Self {
			inner,
			#[cfg(verus_keep_ghost)]
			data: rbsp,
			#[cfg(verus_keep_ghost)]
			pos: 0,
			#[cfg(verus_keep_ghost)]
			end: rbsp.len() * 8,
		};
		#[cfg(verus_keep_ghost)]
		let reader = Self { end, ..reader };
		Ok(reader)
	}

	/// Whether syntax remains before the trailing bits (`more_rbsp_data()`, 7.2).
	#[cfg_attr(verus_keep_ghost, verifier::external_body)]
	#[cfg_attr(verus_keep_ghost, verus_spec(requires self.wf(),))]
	pub fn more_data(&self) -> bool {
		self.inner.has_bits()
	}

	/// Whether the reader sits on a byte boundary (`byte_aligned()`, 7.2).
	#[cfg_attr(verus_keep_ghost, verifier::external_body)]
	#[cfg_attr(verus_keep_ghost, verus_spec(requires self.wf(),))]
	pub fn byte_aligned(&self) -> bool {
		self.inner.is_aligned()
	}

	/// Number of RBSP bits consumed.
	#[cfg_attr(verus_keep_ghost, verifier::external_body)]
	#[cfg_attr(verus_keep_ghost, verus_spec(n => requires self.wf(), ensures n <= usize::MAX - 7,))]
	pub fn position(&self) -> usize {
		self.inner.position() as usize
	}

	/// Reads one bit.
	#[cfg_attr(verus_keep_ghost, verifier::external_body)]
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		requires old(self).wf(),
		ensures
			final(self).wf(),
			r is Ok ==> final(self).remaining() + 1 == old(self).remaining(),
	))]
	pub fn read_bit(&mut self) -> Result<bool, Error> {
		let bit = self.inner.flag()?;
		#[cfg(verus_keep_ghost)]
		{
			self.pos = self.inner.position() as usize;
		}
		Ok(bit)
	}

	/// Reads one bit, using the Rattle reader's native name.
	#[cfg_attr(verus_keep_ghost, verifier::external_body)]
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		requires old(self).wf(),
		ensures final(self).wf(),
	))]
	pub fn flag(&mut self) -> Result<bool, Error> {
		self.read_bit()
	}

	/// Reads `u(n)`, an `n`-bit unsigned integer, most significant bit first.
	#[cfg_attr(verus_keep_ghost, verifier::external_body)]
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		requires old(self).wf(),
		ensures
			final(self).wf(),
			r matches Ok(v) ==> (v as nat) < pow2(n as nat),
	))]
	pub fn read_bits(&mut self, n: u32) -> Result<u32, Error> {
		let value = self.inner.bits(n)?;
		#[cfg(verus_keep_ghost)]
		{
			self.pos = self.inner.position() as usize;
		}
		Ok(value)
	}

	/// The next `n` bits, up to 16, without consuming them. Bits past the stop bit read as zeros.
	#[cfg(feature = "decode")]
	#[cfg_attr(verus_keep_ghost, verifier::external_body)]
	#[cfg_attr(verus_keep_ghost, verus_spec(requires self.wf(),))]
	#[inline(always)]
	pub(crate) fn peek_bits(&self, n: u32) -> u32 {
		assert!(n <= 16, "lookahead is limited to the reader's 16-bit window");
		self.inner.peek16() >> (16 - n)
	}

	/// Reads `ue(v)`, an unsigned Exp-Golomb code, up to the 32-bit range (9.1).
	#[cfg_attr(verus_keep_ghost, verifier::external_body)]
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		requires old(self).wf(),
		ensures
			final(self).wf(),
			r matches Ok(v) ==> v < u32::MAX,
	))]
	pub fn read_ue(&mut self) -> Result<u32, Error> {
		let value = self.inner.code()?;
		#[cfg(verus_keep_ghost)]
		{
			self.pos = self.inner.position() as usize;
		}
		Ok(value)
	}

	/// Reads `ue(v)`, refusing a value over `max`.
	#[cfg_attr(verus_keep_ghost, verifier::external_body)]
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		requires old(self).wf(),
		ensures
			final(self).wf(),
			r matches Ok(v) ==> v <= max,
	))]
	pub fn read_ue_max(&mut self, max: u32) -> Result<u32, Error> {
		let value = self.inner.upto(max)?;
		#[cfg(verus_keep_ghost)]
		{
			self.pos = self.inner.position() as usize;
		}
		Ok(value)
	}

	/// Reads `se(v)`, a signed Exp-Golomb code (9.1.1).
	#[cfg_attr(verus_keep_ghost, verifier::external_body)]
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		requires old(self).wf(),
		ensures
			final(self).wf(),
			r matches Ok(v) ==> v > i32::MIN,
	))]
	pub fn read_se(&mut self) -> Result<i32, Error> {
		let value = self.inner.signed_code()?;
		#[cfg(verus_keep_ghost)]
		{
			self.pos = self.inner.position() as usize;
		}
		Ok(value)
	}

	/// Reads `se(v)`, refusing a value outside `min..=max`.
	#[cfg_attr(verus_keep_ghost, verifier::external_body)]
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		requires old(self).wf(),
		ensures
			final(self).wf(),
			r matches Ok(v) ==> min <= v <= max,
	))]
	pub fn read_se_bounded(&mut self, min: i32, max: i32) -> Result<i32, Error> {
		let value = self.inner.signed(min, max)?;
		#[cfg(verus_keep_ghost)]
		{
			self.pos = self.inner.position() as usize;
		}
		Ok(value)
	}
}

/// Removes emulation prevention bytes as [`unescape`] does, stopping at the first damaged sequence.
pub fn unescape_prefix(ebsp: &[u8]) -> (Vec<u8>, Result<(), Error>) {
	let (out, whole) = crate::api::unescape_prefix(ebsp);
	(out, whole.then_some(()).ok_or(Error::Range))
}

/// Removes emulation prevention bytes (7.4.1).
pub fn unescape(ebsp: &[u8], max_bytes: usize) -> Result<Vec<u8>, Error> {
	if ebsp.len() > max_bytes {
		return Err(Error::Budget);
	}
	crate::api::unescape(ebsp, max_bytes)
}

/// Appends an RBSP to `out` with emulation prevention (7.4.1).
pub fn escape(rbsp: &[u8], out: &mut Vec<u8>) {
	crate::api::escape(rbsp, out);
}

/// The first zero byte at or after `from`.
#[cfg(feature = "decode")]
pub(crate) fn next_zero(bytes: &[u8], from: usize) -> usize {
	let rest = &bytes[from..];
	let words = rest.as_chunks::<16>().0.iter();
	let skip = from + 16 * words.take_while(|word| !word.contains(&0)).count();
	let zero = bytes[skip..].iter().position(|&byte| byte == 0);
	zero.map_or(bytes.len(), |zero| skip + zero)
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
