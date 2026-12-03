use crate::chunk_io::{ChunkDeserializationError, ChunkDeserializer, ChunkSerializationError, ChunkSerializer, Packet};
use crate::messages::{
	MessageDeserializationError, MessagePayload, MessageSerializationError, RtmpMessage, UserControlEvent,
};
use crate::time::RtmpTimestamp;
use std::time::Duration;
use thiserror::Error;

/// A chunk or message codec failure in an RTMP session.
#[derive(Debug, Error)]
pub enum CodecError {
	/// Decoding an incoming chunk failed.
	#[error("An error occurred deserializing incoming data: {0}")]
	ChunkDecode(#[from] ChunkDeserializationError),

	/// Encoding an outgoing chunk failed.
	#[error("An error occurred serializing outbound messages: {0}")]
	ChunkEncode(#[from] ChunkSerializationError),

	/// Decoding a message payload failed.
	#[error("An error occurred while attempting to turn a message payload into an RTMP message: {0}")]
	MessageDecode(#[from] MessageDeserializationError),

	/// Encoding a message payload failed.
	#[error("An error occurred while attempting to turn an RTMP message into a message payload: {0}")]
	MessageEncode(#[from] MessageSerializationError),
}

#[derive(Default)]
pub(super) struct Connection {
	pub(super) serializer: ChunkSerializer,
	pub(super) deserializer: ChunkDeserializer,
	pub(super) peer_window_ack_size: Option<u32>,
	pub(super) bytes_received: u64,
	pub(super) bytes_received_at_last_ack: u64,
}

pub(super) trait Session {
	type Error: From<CodecError>;
	type Result;
	fn connection(&mut self) -> &mut Connection;

	fn handle_message(
		&mut self,
		payload: MessagePayload,
		timestamp: RtmpTimestamp,
	) -> Result<Vec<Self::Result>, Self::Error>;
	fn outbound(packet: Packet) -> Self::Result;

	fn receive(&mut self, mut bytes: &[u8], elapsed: Duration) -> Result<Vec<Self::Result>, Self::Error> {
		let timestamp = RtmpTimestamp::from_elapsed(elapsed);
		let mut results = Vec::new();
		self.connection().bytes_received += bytes.len() as u64;
		while let Some(payload) = self
			.connection()
			.deserializer
			.get_next_message(bytes)
			.map_err(CodecError::from)?
		{
			results.extend(self.handle_message(payload, timestamp)?);
			bytes = &[];
		}
		// A window received in this read already applies to its bytes.
		if let Some(packet) = self.acknowledge(timestamp)? {
			results.push(Self::outbound(packet));
		}
		Ok(results)
	}

	fn send(
		&mut self,
		message: RtmpMessage,
		timestamp: RtmpTimestamp,
		stream_id: u32,
		force_uncompressed: bool,
		can_be_dropped: bool,
	) -> Result<Packet, Self::Error> {
		let payload = message
			.into_message_payload(timestamp, stream_id)
			.map_err(CodecError::from)?;
		Ok(self
			.connection()
			.serializer
			.serialize(&payload, force_uncompressed, can_be_dropped)
			.map_err(CodecError::from)?)
	}

	fn acknowledge(&mut self, timestamp: RtmpTimestamp) -> Result<Option<Packet>, Self::Error> {
		let connection = self.connection();
		let received = connection.bytes_received;
		if connection
			.peer_window_ack_size
			.is_some_and(|window| received - connection.bytes_received_at_last_ack >= u64::from(window))
		{
			// RTMP carries the cumulative count modulo 2^32.
			let message = RtmpMessage::Acknowledgement {
				sequence_number: received as u32,
			};
			let packet = self.send(message, timestamp, 0, false, false)?;
			self.connection().bytes_received_at_last_ack = received;
			Ok(Some(packet))
		} else {
			Ok(None)
		}
	}

	fn ping(&mut self, elapsed: Duration) -> Result<(Packet, RtmpTimestamp), Self::Error> {
		let timestamp = RtmpTimestamp::from_elapsed(elapsed);
		let message = RtmpMessage::UserControl(UserControlEvent::PingRequest(timestamp));
		Ok((self.send(message, timestamp, 0, false, false)?, timestamp))
	}

	fn pong(&mut self, echo: RtmpTimestamp, timestamp: RtmpTimestamp) -> Result<Packet, Self::Error> {
		self.send(
			RtmpMessage::UserControl(UserControlEvent::PingResponse(echo)),
			timestamp,
			0,
			false,
			false,
		)
	}
}
