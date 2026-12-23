use crate::Error;
use crate::chunk_io::{ChunkDeserializer, ChunkSerializer};
use crate::messages::{PeerBandwidthLimitType, RtmpMessage, UserControlEvent};
use crate::time::RtmpTimestamp;
use std::num::NonZeroU32;

/// One connection's chunk codec and flow control, which both sides share.
#[derive(Default)]
pub(crate) struct Connection {
	pub(crate) serializer: ChunkSerializer,
	pub(crate) deserializer: ChunkDeserializer,
	/// How many bytes the peer may send between our acknowledgements. A zero window would
	/// acknowledge every read, so it disables acknowledgements like no window at all.
	pub(crate) peer_window_ack_size: Option<NonZeroU32>,
	pub(crate) bytes_received: u64,
	pub(crate) bytes_received_at_last_ack: u64,
	/// The peer's bandwidth limit in effect, which a Soft or Dynamic limit refines.
	peer_bandwidth: Option<(u32, PeerBandwidthLimitType)>,
	/// The window we last announced, so a bandwidth limit announces only a change.
	window_ack_size_sent: Option<u32>,
}

impl Connection {
	pub(crate) fn send(
		&mut self,
		message: RtmpMessage,
		timestamp: RtmpTimestamp,
		stream_id: u32,
		force_uncompressed: bool,
	) -> Result<Vec<u8>, Error> {
		let payload = message.into_message_payload(timestamp, stream_id)?;
		Ok(self.serializer.serialize(&payload, force_uncompressed)?)
	}

	pub(crate) fn acknowledge(&mut self, timestamp: RtmpTimestamp) -> Result<Option<Vec<u8>>, Error> {
		let received = self.bytes_received;
		if self
			.peer_window_ack_size
			.is_some_and(|window| received - self.bytes_received_at_last_ack >= u64::from(window.get()))
		{
			// RTMP carries the cumulative count modulo 2^32.
			let message = RtmpMessage::Acknowledgement {
				sequence_number: received as u32,
			};
			let packet = self.send(message, timestamp, 0, false)?;
			self.bytes_received_at_last_ack = received;
			Ok(Some(packet))
		} else {
			Ok(None)
		}
	}

	/// Announces how many bytes we may send before the peer must acknowledge them.
	pub(crate) fn window_acknowledgement(
		&mut self,
		size: u32,
		timestamp: RtmpTimestamp,
		force_uncompressed: bool,
	) -> Result<Vec<u8>, Error> {
		let packet = self.send(
			RtmpMessage::WindowAcknowledgement { size },
			timestamp,
			0,
			force_uncompressed,
		)?;
		self.window_ack_size_sent = Some(size);
		Ok(packet)
	}

	/// Applies the peer's bandwidth limit (RTMP 5.4.5), answering with the window it implies
	/// when that differs from the one last announced.
	fn set_peer_bandwidth(
		&mut self,
		size: u32,
		limit_type: PeerBandwidthLimitType,
		timestamp: RtmpTimestamp,
	) -> Result<Option<Vec<u8>>, Error> {
		use PeerBandwidthLimitType::{Dynamic, Hard, Soft};
		let limit = match (limit_type, &self.peer_bandwidth) {
			(Hard, _) | (Dynamic, Some((_, Hard))) => (size, Hard),
			(Soft, Some((current, _))) => (size.min(*current), Soft),
			(Soft, None) => (size, Soft),
			// A dynamic limit applies only over a hard one.
			(Dynamic, _) => return Ok(None),
		};
		let window = limit.0;
		self.peer_bandwidth = Some(limit);
		if self.window_ack_size_sent == Some(window) {
			return Ok(None);
		}
		self.window_acknowledgement(window, timestamp, false).map(Some)
	}

	/// The window we last announced to the peer, if any.
	pub(crate) fn announced_window(&self) -> Option<u32> {
		self.window_ack_size_sent
	}

	pub(crate) fn pong(&mut self, echo: RtmpTimestamp, timestamp: RtmpTimestamp) -> Result<Vec<u8>, Error> {
		self.send(
			RtmpMessage::UserControl(UserControlEvent::PingResponse(echo)),
			timestamp,
			0,
			false,
		)
	}

	/// Applies `message`'s effect on the connection, returning any answer.
	pub(crate) fn control(
		&mut self,
		message: RtmpMessage,
		outbound_timestamp: RtmpTimestamp,
	) -> Result<Option<Vec<u8>>, Error> {
		match message {
			RtmpMessage::Abort { stream_id } => self.deserializer.abort(stream_id),
			RtmpMessage::SetChunkSize { size } => self.deserializer.set_max_chunk_size(size as usize)?,
			RtmpMessage::WindowAcknowledgement { size } => self.peer_window_ack_size = NonZeroU32::new(size),
			RtmpMessage::SetPeerBandwidth { size, limit_type } => {
				return self.set_peer_bandwidth(size, limit_type, outbound_timestamp);
			}
			RtmpMessage::UserControl(UserControlEvent::PingRequest(timestamp)) => {
				return self.pong(timestamp, outbound_timestamp).map(Some);
			}
			_ => {}
		}
		Ok(None)
	}
}

#[cfg(test)]
mod test;
