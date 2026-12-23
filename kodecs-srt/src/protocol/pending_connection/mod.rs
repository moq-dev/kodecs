pub(crate) mod connect;
mod hsv5;
pub(crate) mod listen;

use std::net::SocketAddr;

use crate::packet::*;

/// Why a packet could not advance the handshake, which waits on for a valid one.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ConnectError {
	/// The peer cannot support the configured encrypted media direction.
	#[error("peer cannot carry the configured encrypted media direction")]
	IncompatibleMediaDirection,
	/// Data arrived while waiting for handshake control traffic.
	#[error("Expected Control packet, found {0:?}")]
	ControlExpected(DataPacket),
	/// A control packet other than a handshake arrived.
	#[error("expected a handshake packet")]
	HandshakeExpected,
	/// A handshake other than the induction response arrived.
	#[error("expected an induction handshake")]
	InductionExpected,
	/// Expected peer address followed by the actual source.
	#[error("Expected packets from different host, expected: {0} found: {1}")]
	UnexpectedHost(SocketAddr, SocketAddr),
	/// A handshake other than a conclusion arrived.
	#[error("expected a conclusion handshake")]
	ConclusionExpected,
	/// Unsupported handshake version received from the peer.
	#[error("Unsupported protocol version, expected: v5 found v{0}")]
	UnsupportedProtocolVersion(u32),
	/// Expected SYN cookie followed by the received cookie.
	#[error("Received invalid cookie, expected {0}, got {1}")]
	InvalidHandshakeCookie(i32, i32),
	/// The caller received a handshake request extension instead of a response.
	#[error("Initiator got handshake flags, but expected response, not request")]
	ExpectedHsResp,
	/// The required handshake extension was missing.
	#[error("Responder expected handshake flags, but got none")]
	ExpectedExtFlags,
}

/// Why a listener's answer leaves a caller unable to connect.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum HandshakeError {
	/// It asked for a feature this crate does not implement.
	#[error("listener asked for unsupported {0:?}")]
	Unsupported(Unsupported),
	/// It negotiated packets of this many bytes, too few to carry data.
	#[error("listener negotiated a packet size of {0} bytes")]
	PacketSize(u64),
	/// It left no room for a packet in flight.
	#[error("listener negotiated a zero flight window")]
	FlowWindow,
	/// It did not key the connection as asked: no key material for a passphrase, or some
	/// without one.
	#[error("listener did not match the encryption asked for")]
	Encryption,
	/// It cannot carry encrypted media in the direction asked for.
	#[error("listener cannot carry the encrypted media direction asked for")]
	Direction,
}
