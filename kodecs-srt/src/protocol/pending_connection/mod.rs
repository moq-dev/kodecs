pub(crate) mod connect;
pub(crate) mod listen;

use std::{net::SocketAddr, time::Duration};

use crate::{
	Instant,
	api::{Agreement, Direction, Terms},
	connection::ConnectionSettings,
	options::*,
	packet::*,
	protocol::time::TimeBase,
	settings::*,
};

/// Why a packet could not advance the handshake, which waits on for a valid one.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ConnectError {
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

/// The handshake in `packet`, and when it left.
pub(crate) fn handshake(packet: Packet) -> Result<(TimeStamp, HandshakeControlInfo), ConnectError> {
	match packet {
		Packet::Control(control) => match control.control_type {
			ControlTypes::Handshake(shake) => Ok((control.timestamp, shake)),
			_ => Err(ConnectError::HandshakeExpected),
		},
		Packet::Data(data) => Err(ConnectError::ControlExpected(data)),
	}
}

impl ConnInitSettings {
	/// What this side brings to a handshake as `socket`.
	fn terms(&self, socket: SocketId) -> Terms {
		// The handshake has whole milliseconds, of which it fits as many as a `Config` takes.
		let millis = |latency: Duration| latency.as_millis().try_into().unwrap_or(u16::MAX);
		Terms {
			socket,
			segment: self.max_segment_size,
			flow: self.max_flow_size,
			payload: self.max_payload_size,
			send_ms: millis(self.send_latency),
			receive_ms: millis(self.recv_latency),
			direction: match self.encryption.as_ref().map(|encryption| encryption.direction) {
				None => Direction::Plain,
				Some(MediaDirection::Send) => Direction::Send,
				Some(MediaDirection::Receive) => Direction::Receive,
			},
		}
	}

	/// The connection that both sides agreed to, as the last handshake from `remote` said it when it
	/// arrived at `now`. This side's clock began at `start`.
	fn open(
		&self,
		agreed: Agreement,
		local_sockid: SocketId,
		peer: &HandshakeControlInfo,
		(remote, now, timestamp): (SocketAddr, Instant, TimeStamp),
		(start, rtt): (Instant, Duration),
	) -> ConnectionSettings {
		ConnectionSettings {
			remote,
			rtt,
			socket_start_time: start,
			peer_clock: TimeBase::at(now, timestamp),
			remote_sockid: peer.socket_id,
			init_seq_num: peer.init_seq_num,
			max_flow_size: PacketCount(agreed.flow),
			max_payload_size: PacketSize(agreed.payload),
			max_recv_payload_size: PacketSize(agreed.receive_payload),
			send_tsbpd_latency: Duration::from_millis(agreed.send_ms.into()),
			recv_tsbpd_latency: Duration::from_millis(agreed.receive_ms.into()),
			local_sockid,
			recv_buffer_size: self.recv_buffer_size,
			send_buffer_size: self.send_buffer_size,
			peer_idle_timeout: self.peer_idle_timeout,
			too_late_packet_drop: agreed.drop_late,
			peer_too_late_packet_drop: agreed.peer_drops_late,
			peer_last_seen: now,
		}
	}
}

#[cfg(test)]
mod test;
