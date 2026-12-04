//! A range coder running in either direction, for the steps libopus shares between its
//! encoder and decoder behind an `encode` flag.

use crate::safe::range;

/// The range coder of a frame being encoded or decoded.
pub(super) enum Coder<'c, 'a> {
	Encode(&'c mut range::Encoder<'a>),
	Decode(&'c mut range::Decoder<'a>),
}

impl<'a> Coder<'_, 'a> {
	pub(super) fn encoding(&self) -> bool {
		matches!(self, Self::Encode(_))
	}

	/// The encoder, for the encoder's own searches.
	///
	/// # Panics
	///
	/// When decoding.
	pub(super) fn encoder(&mut self) -> &mut range::Encoder<'a> {
		match self {
			Self::Encode(enc) => enc,
			Self::Decode(_) => panic!("only the encoder searches"),
		}
	}

	pub(super) fn tell_frac(&self) -> u32 {
		match self {
			Self::Encode(enc) => enc.tell_frac(),
			Self::Decode(dec) => dec.tell_frac(),
		}
	}

	/// Encode `bit`, or decode a bit, whose probability of being set is 2 to the power of
	/// `-logp`.
	pub(super) fn bit_logp(&mut self, bit: bool, logp: u32) -> bool {
		match self {
			Self::Encode(enc) => {
				enc.bit_logp(bit, logp);
				bit
			}
			Self::Decode(dec) => dec.bit_logp(logp),
		}
	}

	/// Encode `value`, or decode a value, uniform below `total`.
	pub(super) fn uint(&mut self, value: u32, total: u32) -> u32 {
		match self {
			Self::Encode(enc) => {
				enc.uint(value, total);
				value
			}
			Self::Decode(dec) => dec.uint(total),
		}
	}

	/// Encode `value`, or decode a value, as `count` raw bits.
	pub(super) fn bits(&mut self, value: u32, count: u32) -> u32 {
		match self {
			Self::Encode(enc) => {
				enc.bits(value, count);
				value
			}
			Self::Decode(dec) => dec.bits(count),
		}
	}
}
