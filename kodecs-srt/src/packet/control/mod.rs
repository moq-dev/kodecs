//! Control packets, which the core parses, writes, and measures.

mod reject;

pub use reject::*;

use bytes::{Buf, BufMut};

use crate::api;
#[cfg(test)]
pub(crate) use crate::api::{AckStatistics, HandshakeVsInfo, HsV5Info, SrtHandshake};
pub(crate) use crate::api::{
	Acknowledgement, CompressedLossList, ControlPacket, ControlTypes, HandshakeControlInfo, KeyingMaterialMessage,
	ShakeType, SrtControlPacket,
};

use super::*;

/// An SRT feature a peer's handshake can ask for that this crate does not implement.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum Unsupported {
	/// A congestion controller other than `live`.
	Congestion,
	/// A packet filter, such as FEC.
	Filter,
	/// Connection bonding.
	Group,
}

impl Unsupported {
	pub(crate) fn of(feature: api::Unsupported) -> Self {
		match feature {
			api::Unsupported::Congestion => Self::Congestion,
			api::Unsupported::Filter => Self::Filter,
			api::Unsupported::Group => Self::Group,
		}
	}
}

impl ControlPacket {
	pub(crate) fn parse(buf: &mut impl Buf, is_ipv6: bool) -> Result<ControlPacket, PacketParseError> {
		let len = buf.remaining();
		if buf.chunk().len() == len {
			let parsed = api::parse_control(buf.chunk(), is_ipv6);
			buf.advance(len);
			parsed
		} else {
			api::parse_control(&buf.copy_to_bytes(len), is_ipv6)
		}
	}

	pub(crate) fn serialize(&self, into: &mut impl BufMut) {
		into.put_slice(&api::encode_control(self));
	}

	pub(crate) fn wire_size(&self) -> usize {
		api::wire_size(self)
	}
}

impl CompressedLossList {
	/// The losses as inclusive `(first, last)` ranges, without expanding them.
	///
	/// A range whose last number is not after its first, or whose end is missing, counts
	/// as its first number alone.
	pub(crate) fn iter_ranges(&self) -> impl Iterator<Item = (SeqNumber, SeqNumber)> + '_ {
		let mut entries = self.0.as_slice();
		std::iter::from_fn(move || {
			let (used, first, last) = api::loss_range(entries)?;
			entries = &entries[used..];
			Some((SeqNumber(first), SeqNumber(last)))
		})
	}
}

impl Acknowledgement {
	pub(crate) fn ack_number(&self) -> SeqNumber {
		match self {
			Self::Lite(number) | Self::Small(number, _) | Self::Full(number, _, _) => *number,
		}
	}

	pub(crate) fn full_ack_seq_number(&self) -> Option<FullAckSeqNumber> {
		match self {
			Self::Full(_, _, number) => Some(*number),
			Self::Lite(_) | Self::Small(_, _) => None,
		}
	}

	pub(crate) fn statistics(&self) -> Option<&api::AckStatistics> {
		match self {
			Self::Small(_, stats) | Self::Full(_, stats, _) => Some(stats),
			Self::Lite(_) => None,
		}
	}
}

#[cfg(test)]
mod test;
