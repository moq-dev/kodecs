// Packet structures
// see https://tools.ietf.org/html/draft-gg-udt-03#page-5

pub(crate) mod control;
mod data;
mod error;
mod numbers;
mod time;

pub(crate) use control::*;
pub(crate) use data::*;
pub(crate) use error::*;
pub(crate) use numbers::*;
pub(crate) use time::*;

use std::fmt::{self, Debug, Formatter};

use bytes::{Buf, BufMut};

use crate::api;

/// One SRT packet carried in a UDP datagram.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Packet {
	/// A media message or one fragment of it.
	Data(DataPacket),
	/// Handshake, feedback or other transport control traffic.
	/// Boxed, so that media, which most packets are, doesn't move room for a handshake.
	Control(Box<ControlPacket>),
}

impl Packet {
	pub(crate) const SRT_HEADER_SIZE: usize = 16;
	/// With the headers of IPv4 and UDP.
	pub(crate) const HEADER_SIZE: u64 = 20 + 8 + Self::SRT_HEADER_SIZE as u64;

	/// Read the destination socket ID from the SRT header.
	pub(crate) fn dest_sockid(&self) -> SocketId {
		match self {
			Packet::Data(data) => data.dest_sockid,
			Packet::Control(control) => control.dest_sockid,
		}
	}

	pub(crate) fn control(&self) -> Option<&ControlPacket> {
		if let Packet::Control(c) = self { Some(c) } else { None }
	}

	/// What it says, unless it is media.
	#[cfg(test)]
	pub(crate) fn control_type(self) -> Option<ControlTypes> {
		match self {
			Packet::Control(control) => Some(control.control_type),
			Packet::Data(_) => None,
		}
	}

	/// Wire size of the packet, including IP+UDP+SRT headers
	pub(crate) fn wire_size(&self) -> usize {
		match self {
			Packet::Data(d) => d.wire_size(),
			Packet::Control(c) => c.wire_size(),
		}
	}

	/// Parse one UDP payload, using `is_ipv6` to interpret the handshake address.
	///
	/// Returns [`PacketParseError`] for truncated, malformed or unsupported fields.
	/// The buffer may advance even on error. Discard the rest of that datagram.
	pub(crate) fn parse<T: Buf>(buf: &mut T, is_ipv6: bool) -> Result<Packet, PacketParseError> {
		// Buffer must be at least 16 bytes,
		// the length of a header packet
		if buf.remaining() < 16 {
			return Err(PacketParseError::NotEnoughData);
		}

		Ok(if !api::is_control(buf.chunk()[0]) {
			Packet::Data(DataPacket::parse(buf)?)
		} else {
			ControlPacket::parse(buf, is_ipv6)?.into()
		})
	}

	/// Append the UDP payload, including its SRT header.
	///
	/// # Panics
	/// A fixed-size destination can panic if it lacks space for the packet.
	pub(crate) fn serialize<T: BufMut>(&self, into: &mut T) {
		match *self {
			Packet::Control(ref control) => {
				control.serialize(into);
			}
			Packet::Data(ref data) => {
				data.serialize(into);
			}
		}
	}
}

impl From<DataPacket> for Packet {
	fn from(dp: DataPacket) -> Self {
		Packet::Data(dp)
	}
}

impl From<ControlPacket> for Packet {
	fn from(cp: ControlPacket) -> Self {
		Packet::Control(Box::new(cp))
	}
}

/// A control packet as logs show it: without key material, or whatever a caller put in its handshake.
pub(crate) struct Redacted<'a>(pub(crate) &'a ControlPacket);

impl Debug for Redacted<'_> {
	fn fmt(&self, f: &mut Formatter) -> fmt::Result {
		let control = self.0;
		write!(f, "{{ts={} dst={} ", control.timestamp.0, control.dest_sockid.0)?;
		match &control.control_type {
			ControlTypes::Handshake(shake) => write!(f, "Handshake({:?})}}", shake.shake_type),
			ControlTypes::Srt(srt) => {
				let name = match srt {
					api::SrtControlPacket::Reject => "Reject",
					api::SrtControlPacket::HandshakeRequest(_) => "HandshakeRequest",
					api::SrtControlPacket::HandshakeResponse(_) => "HandshakeResponse",
					api::SrtControlPacket::KeyRefreshRequest(_) => "KeyRefreshRequest",
					api::SrtControlPacket::KeyRefreshResponse(_) => "KeyRefreshResponse",
					api::SrtControlPacket::StreamId(_) => "StreamId",
				};
				write!(f, "Srt({name})}}")
			}
			control => write!(f, "{control:?}}}"),
		}
	}
}

impl Debug for Packet {
	fn fmt(&self, f: &mut Formatter) -> fmt::Result {
		match self {
			Packet::Data(data) => write!(f, "{data:?}"),
			Packet::Control(control) => write!(f, "{:?}", Redacted(control)),
		}
	}
}
