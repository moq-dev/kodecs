use super::chunk_header::{ChunkHeader, ChunkHeaderFormat};
use crate::chunk_io::ChunkSerializationError;
use crate::messages::{MessagePayload, RtmpMessage};
use crate::time::RtmpTimestamp;
use std::collections::HashMap;

const INITIAL_MAX_CHUNK_SIZE: u32 = 128;
const MAX_INITIAL_TIMESTAMP: u32 = 16777215;

/// An outbound data packet containing the at least one RTMP chunk with a single RTMP message.
/// The packet can be flagged as droppable because video and audio packets may be allowed to be
/// dropped if there is not enough bandwidth for the current bitrate.  This allows live video
/// to be kept in real time and to prevent getting backed up when redistributing live video when
/// the network conditions don't allow the current bitrate.
#[derive(Debug, PartialEq)]
pub struct Packet {
	pub bytes: Vec<u8>,
	pub can_be_dropped: bool,
}

/// Allows serializing RTMP messages into RTMP chunks.
///
/// Due to the nature of the RTMP chunking protocol, the same serializer should be used
/// for all messages that need to be sent to the same peer.
pub struct ChunkSerializer {
	previous_headers: HashMap<u32, ChunkHeader>,
	max_chunk_size: u32,
}

impl Default for ChunkSerializer {
	fn default() -> Self {
		Self::new()
	}
}

impl ChunkSerializer {
	/// Creates a new `ChunkSerializer`.
	///
	/// By default (per the RTMP specification) the serializer will break any message into RTMP
	/// chunks with a max size of 128.  To change this amount a call to `set_max_chunk_size()` is
	/// required.
	pub fn new() -> ChunkSerializer {
		ChunkSerializer {
			max_chunk_size: INITIAL_MAX_CHUNK_SIZE,
			previous_headers: HashMap::new(),
		}
	}

	/// Changes the maximum amount of bytes from RTMP messages that can be in a single RTMP chunk.
	///
	/// Changing the maximum chunk size requires notifying the receiver of the change, as it will
	/// affect every chunk you send out from here on out.  Therefore, when this method is called
	/// we automatically serialize a `SetChunkSize` RTMP message to be sent to the peer.  This
	/// packet *must* be sent and cannot be ignored.
	pub fn set_max_chunk_size(
		&mut self,
		new_size: u32,
		time: RtmpTimestamp,
	) -> Result<Packet, ChunkSerializationError> {
		// Zero would never advance through a payload, splitting it into empty chunks forever.
		if !(1..=super::MAX_CHUNK_SIZE).contains(&new_size) {
			return Err(ChunkSerializationError::InvalidMaxChunkSize {
				attempted_chunk_size: new_size,
			});
		}

		let set_chunk_size_message = RtmpMessage::SetChunkSize { size: new_size };
		let message_payload = MessagePayload::from_rtmp_message(set_chunk_size_message, time, 0)?;
		let packet = self.serialize(&message_payload, true, false)?;

		self.max_chunk_size = new_size;
		Ok(packet)
	}

	/// Turns an RTMP message payload into binary data (representing RTMP chunks) that can be
	/// sent over the network.
	///
	/// The RTMP chunk format has a basic form of header compression it utilizes.  If a chunk
	/// is sent with some header information, and the next chunk to be generated has a lot of
	/// similar header information, than the subsequent chunk can ommit some information and flag
	/// itself as requiring information from the previous chunk.
	///
	/// This compression can be bypassed by setting `force_uncompressed` to `true`.  This is
	/// required in certain circumstances, as some encoders or video players require the initial
	/// RTMP messages (after the handshake) to always be type 0 chunks (uncompressed).  The reason
	/// for this is unclear, but in these circumstances the clients or servers will not work
	/// properly without it.
	///
	/// If the message to be serialized is a video or audio data message, and it's not a a/v header,
	/// then it can be safe to set `can_be_dropped` to `true`.  This will mark the packet so that
	/// the network transport mechanisms can make a decision if the packet should be dropped (if
	/// there's not enough bandwidth to keep the stream in real time) or if it should be enqueued
	/// even if backlogged.   Setting this to `true` makes sure that if the packet is dropped that
	/// the receiver will not have deserialization problems on any subsequent RTMP chunks.
	pub fn serialize(
		&mut self,
		message: &MessagePayload,
		force_uncompressed: bool,
		can_be_dropped: bool,
	) -> Result<Packet, ChunkSerializationError> {
		if message.data.len() > 16777215 {
			return Err(ChunkSerializationError::MessageTooLong {
				size: message.data.len() as u32,
			});
		}

		let mut bytes = Vec::new();

		let mut chunks = message.data.chunks(self.max_chunk_size as usize);
		// Even a message with an empty body needs its first header.
		let first = chunks.next().unwrap_or_default();
		self.add_chunk(&mut bytes, force_uncompressed, message, false, first, can_be_dropped);
		for chunk in chunks {
			self.add_chunk(&mut bytes, force_uncompressed, message, true, chunk, can_be_dropped);
		}

		Ok(Packet { bytes, can_be_dropped })
	}

	fn add_chunk(
		&mut self,
		bytes: &mut Vec<u8>,
		force_uncompressed: bool,
		message: &MessagePayload,
		continued_chunk: bool,
		data_to_write: &[u8],
		can_be_dropped: bool,
	) {
		let csid = get_csid_for_message_type(message.type_id);
		let mut header = ChunkHeader {
			chunk_stream_id: u32::from(csid),
			timestamp: message.timestamp,
			timestamp_field: 0,
			message_type_id: message.type_id,
			message_stream_id: message.message_stream_id,
			message_length: message.data.len() as u32,
			can_be_dropped,
		};

		let header_format = if force_uncompressed {
			ChunkHeaderFormat::Full
		} else {
			match self.previous_headers.get(&header.chunk_stream_id) {
				None => ChunkHeaderFormat::Full,
				Some(previous_header) => {
					if continued_chunk {
						//  https://github.com/melpon/rfc/blob/master/rtmp.md#53124-type-3
						//  Continued chunks should use Format Type 3.
						//  Streaming into Twitch was breaking when a payload exceeded the max chunk size
						//  Continued chunks may add extended timestamp, set timestamp field as previous timestamp_field
						header.timestamp_field = previous_header.timestamp_field;
						ChunkHeaderFormat::Empty
					} else if previous_header.can_be_dropped {
						// If the previous packet was able to be dropped, we don't know if it was (or will be)
						// therefore the next packet must be a type 0 chunk as a precaution.  Otherwise
						// we risk the peer not being able to deserialize this packet.
						ChunkHeaderFormat::Full
					} else {
						header.timestamp_field = (header.timestamp - previous_header.timestamp).value;
						get_header_format(&mut header, previous_header)
					}
				}
			}
		};

		if header_format == ChunkHeaderFormat::Full {
			header.timestamp_field = header.timestamp.value;
		}

		// Our outbound CSIDs (2 through 6) fit in a one-byte basic header.
		bytes.push((header_format as u8) << 6 | csid);
		if header_format != ChunkHeaderFormat::Empty {
			let timestamp = header.timestamp_field.min(MAX_INITIAL_TIMESTAMP);
			bytes.extend_from_slice(&timestamp.to_be_bytes()[1..]);
		}
		if matches!(
			header_format,
			ChunkHeaderFormat::Full | ChunkHeaderFormat::TimeDeltaWithoutMessageStreamId
		) {
			bytes.extend_from_slice(&header.message_length.to_be_bytes()[1..]);
			bytes.push(header.message_type_id);
		}
		if header_format == ChunkHeaderFormat::Full {
			bytes.extend_from_slice(&header.message_stream_id.to_le_bytes());
		}
		if header.timestamp_field >= MAX_INITIAL_TIMESTAMP {
			bytes.extend_from_slice(&header.timestamp_field.to_be_bytes());
		}
		bytes.extend_from_slice(data_to_write);
		self.previous_headers.insert(header.chunk_stream_id, header);
	}
}

fn get_csid_for_message_type(message_type_id: u8) -> u8 {
	// Naive resolution, purpose (afaik) is to allow repeated messages
	// to utilize header compression by spreading them across chunk streams
	match message_type_id {
		1..=6 => 2,
		18 | 19 => 3,
		9 => 4,
		8 => 5,
		_ => 6,
	}
}

fn get_header_format(current_header: &mut ChunkHeader, previous_header: &ChunkHeader) -> ChunkHeaderFormat {
	if current_header.message_stream_id != previous_header.message_stream_id {
		return ChunkHeaderFormat::Full;
	}

	if current_header.message_type_id != previous_header.message_type_id
		|| current_header.message_length != previous_header.message_length
	{
		return ChunkHeaderFormat::TimeDeltaWithoutMessageStreamId;
	}

	if current_header.timestamp_field != previous_header.timestamp_field {
		return ChunkHeaderFormat::TimeDeltaOnly;
	}

	ChunkHeaderFormat::Empty
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::chunk_io::ChunkDeserializer;
	use crate::time::RtmpTimestamp;
	use byteorder::{BigEndian, LittleEndian, ReadBytesExt};
	use bytes::Bytes;
	use std::io::{Cursor, Read};

	#[test]
	fn round_trip_preserves_every_message_at_chunk_boundaries() {
		for size in [1, 2, 128] {
			let mut serializer = ChunkSerializer::new();
			let mut receiver = ChunkDeserializer::new();
			let control = serializer.set_max_chunk_size(size, RtmpTimestamp::new(0)).unwrap();
			let control = receiver.get_next_message(&control.bytes).unwrap().unwrap();
			assert_eq!(control.to_rtmp_message().unwrap(), RtmpMessage::SetChunkSize { size });
			receiver.set_max_chunk_size(size as usize).unwrap();
			for (index, len) in [0, 0, size - 1, size, size + 1, 0].into_iter().enumerate() {
				let message = MessagePayload {
					timestamp: RtmpTimestamp::new(index as u32),
					type_id: 18,
					message_stream_id: 1,
					data: Bytes::from(vec![index as u8; len as usize]),
				};
				let packet = serializer.serialize(&message, false, false).unwrap();
				assert_eq!(receiver.get_next_message(&packet.bytes).unwrap(), Some(message));
				assert_eq!(receiver.get_next_message(&[]).unwrap(), None);
			}
		}
	}

	/// A zero chunk size would never advance through a payload, so it is refused and the
	/// serializer keeps its size.
	#[test]
	fn zero_max_chunk_size_is_refused() {
		let mut serializer = ChunkSerializer::new();
		assert!(serializer.set_max_chunk_size(0, RtmpTimestamp::new(0)).is_err());
		let payload = MessagePayload {
			type_id: 9,
			data: Bytes::from(vec![1; 300]),
			..MessagePayload::new()
		};
		assert!(serializer.serialize(&payload, false, false).unwrap().bytes.len() > 300);
	}

	#[test]
	fn type_0_chunk_for_first_message_with_small_timestamp() {
		let message1 = MessagePayload {
			timestamp: RtmpTimestamp::new(72),
			type_id: 50,
			message_stream_id: 12,
			data: Bytes::from(vec![1_u8, 2_u8, 3_u8, 4_u8]),
		};

		let mut serializer = ChunkSerializer::new();
		let packet = serializer.serialize(&message1, false, false).unwrap();

		let mut cursor = Cursor::new(packet.bytes);
		assert_eq!(cursor.read_u8().unwrap(), 6, "Unexpected csid value");
		assert_eq!(
			cursor.read_u24::<BigEndian>().unwrap(),
			72,
			"Unexpected timestamp value"
		);
		assert_eq!(
			cursor.read_u24::<BigEndian>().unwrap(),
			4,
			"Unexpected message length value"
		);
		assert_eq!(cursor.read_u8().unwrap(), 50, "Unexpected type id");
		assert_eq!(
			cursor.read_u32::<LittleEndian>().unwrap(),
			12,
			"Unexpected message stream id"
		);

		let mut payload_bytes = [0_u8; 50];
		let bytes_read = cursor.read(&mut payload_bytes[..]).unwrap();
		assert_eq!(bytes_read, 4, "Unexpected payload bytes read");
		assert_eq!(
			&payload_bytes[..bytes_read],
			&message1.data[..],
			"Unexpected payload contents"
		);
	}

	#[test]
	fn type_0_chunk_for_first_message_with_extended_timestamp() {
		let message1 = MessagePayload {
			timestamp: RtmpTimestamp::new(16777216),
			type_id: 50,
			message_stream_id: 12,
			data: Bytes::from(vec![1_u8, 2_u8, 3_u8, 4_u8]),
		};

		let mut serializer = ChunkSerializer::new();
		let packet = serializer.serialize(&message1, false, false).unwrap();

		let mut cursor = Cursor::new(packet.bytes);
		assert_eq!(cursor.read_u8().unwrap(), 6, "Unexpected csid value");
		assert_eq!(
			cursor.read_u24::<BigEndian>().unwrap(),
			16777215,
			"Unexpected timestamp value"
		);
		assert_eq!(
			cursor.read_u24::<BigEndian>().unwrap(),
			4,
			"Unexpected message length value"
		);
		assert_eq!(cursor.read_u8().unwrap(), 50, "Unexpected type id");
		assert_eq!(
			cursor.read_u32::<LittleEndian>().unwrap(),
			12,
			"Unexpected message stream id"
		);
		assert_eq!(
			cursor.read_u32::<BigEndian>().unwrap(),
			16777216,
			"Unexpected extended timestamp"
		);

		let mut payload_bytes = [0_u8; 50];
		let bytes_read = cursor.read(&mut payload_bytes[..]).unwrap();
		assert_eq!(bytes_read, 4, "Unexpected payload bytes read");
		assert_eq!(
			&payload_bytes[..bytes_read],
			[1_u8, 2_u8, 3_u8, 4_u8],
			"Unexpected payload contents"
		);
	}

	#[test]
	fn type_1_chunk_for_second_message_with_same_stream_id_and_different_message_length_and_different_type_id_and_small_timestamp()
	 {
		let message1 = MessagePayload {
			timestamp: RtmpTimestamp::new(72),
			type_id: 50,
			message_stream_id: 12,
			data: Bytes::from(vec![1_u8, 2_u8, 3_u8, 4_u8]),
		};

		let message2 = MessagePayload {
			timestamp: RtmpTimestamp::new(82),
			type_id: 51,
			message_stream_id: 12,
			data: Bytes::from(vec![1_u8, 2_u8, 3_u8]),
		};

		let mut serializer = ChunkSerializer::new();
		let _ = serializer.serialize(&message1, false, false).unwrap();
		let packet = serializer.serialize(&message2, false, false).unwrap();

		let mut cursor = Cursor::new(packet.bytes);
		assert_eq!(cursor.read_u8().unwrap(), 6 | 0b01000000, "Unexpected csid value");
		assert_eq!(
			cursor.read_u24::<BigEndian>().unwrap(),
			10,
			"Unexpected timestamp value"
		);
		assert_eq!(
			cursor.read_u24::<BigEndian>().unwrap(),
			3,
			"Unexpected message length value"
		);
		assert_eq!(cursor.read_u8().unwrap(), 51, "Unexpected type id");

		let mut payload_bytes = [0_u8; 50];
		let bytes_read = cursor.read(&mut payload_bytes[..]).unwrap();
		assert_eq!(bytes_read, 3, "Unexpected payload bytes read");
		assert_eq!(
			&payload_bytes[..bytes_read],
			&[1_u8, 2_u8, 3_u8],
			"Unexpected payload contents"
		);
	}

	#[test]
	fn type_1_chunk_for_second_message_with_same_stream_id_and_different_message_length_and_different_type_id_and_extended_timestamp()
	 {
		let message1 = MessagePayload {
			timestamp: RtmpTimestamp::new(10),
			type_id: 50,
			message_stream_id: 12,
			data: Bytes::from(vec![1_u8, 2_u8, 3_u8, 4_u8]),
		};

		let message2 = MessagePayload {
			timestamp: RtmpTimestamp::new(16777226),
			type_id: 51,
			message_stream_id: 12,
			data: Bytes::from(vec![1_u8, 2_u8, 3_u8]),
		};

		let mut serializer = ChunkSerializer::new();
		let _ = serializer.serialize(&message1, false, false).unwrap();
		let packet = serializer.serialize(&message2, false, false).unwrap();

		let mut cursor = Cursor::new(packet.bytes);
		assert_eq!(cursor.read_u8().unwrap(), 6 | 0b01000000, "Unexpected csid value");
		assert_eq!(
			cursor.read_u24::<BigEndian>().unwrap(),
			16777215,
			"Unexpected timestamp value"
		);
		assert_eq!(
			cursor.read_u24::<BigEndian>().unwrap(),
			3,
			"Unexpected message length value"
		);
		assert_eq!(cursor.read_u8().unwrap(), 51, "Unexpected type id");
		assert_eq!(
			cursor.read_u32::<BigEndian>().unwrap(),
			16777216,
			"Unexpected extended timestamp"
		);

		let mut payload_bytes = [0_u8; 50];
		let bytes_read = cursor.read(&mut payload_bytes[..]).unwrap();
		assert_eq!(bytes_read, 3, "Unexpected payload bytes read");
		assert_eq!(
			&payload_bytes[..bytes_read],
			&[1_u8, 2_u8, 3_u8],
			"Unexpected payload contents"
		);
	}

	#[test]
	fn type_2_chunk_for_second_message_with_same_stream_id_and_same_message_length_and_same_type_id_and_small_timestamp()
	 {
		let message1 = MessagePayload {
			timestamp: RtmpTimestamp::new(72),
			type_id: 50,
			message_stream_id: 12,
			data: Bytes::from(vec![1_u8, 2_u8, 3_u8, 4_u8]),
		};

		let message2 = MessagePayload {
			timestamp: RtmpTimestamp::new(82),
			type_id: 50,
			message_stream_id: 12,
			data: Bytes::from(vec![5_u8, 6_u8, 7_u8, 8_u8]),
		};

		let mut serializer = ChunkSerializer::new();
		let _ = serializer.serialize(&message1, false, false).unwrap();
		let packet = serializer.serialize(&message2, false, false).unwrap();

		let mut cursor = Cursor::new(packet.bytes);
		assert_eq!(cursor.read_u8().unwrap(), 6 | 0b10000000, "Unexpected csid value");
		assert_eq!(
			cursor.read_u24::<BigEndian>().unwrap(),
			10,
			"Unexpected timestamp value"
		);

		let mut payload_bytes = [0_u8; 50];
		let bytes_read = cursor.read(&mut payload_bytes[..]).unwrap();
		assert_eq!(bytes_read, 4, "Unexpected payload bytes read");
		assert_eq!(
			&payload_bytes[..bytes_read],
			&[5_u8, 6_u8, 7_u8, 8_u8],
			"Unexpected payload contents"
		);
	}

	#[test]
	fn type_2_chunk_for_second_message_with_same_stream_id_and_same_message_length_and_same_type_id_and_extended_timestamp()
	 {
		let message1 = MessagePayload {
			timestamp: RtmpTimestamp::new(10),
			type_id: 50,
			message_stream_id: 12,
			data: Bytes::from(vec![1_u8, 2_u8, 3_u8, 4_u8]),
		};

		let message2 = MessagePayload {
			timestamp: RtmpTimestamp::new(16777226),
			type_id: 50,
			message_stream_id: 12,
			data: Bytes::from(vec![5_u8, 6_u8, 7_u8, 8_u8]),
		};

		let mut serializer = ChunkSerializer::new();
		let _ = serializer.serialize(&message1, false, false).unwrap();
		let packet = serializer.serialize(&message2, false, false).unwrap();

		let mut cursor = Cursor::new(packet.bytes);
		assert_eq!(cursor.read_u8().unwrap(), 6 | 0b10000000, "Unexpected csid value");
		assert_eq!(
			cursor.read_u24::<BigEndian>().unwrap(),
			16777215,
			"Unexpected timestamp value"
		);
		assert_eq!(
			cursor.read_u32::<BigEndian>().unwrap(),
			16777216,
			"Unexpected extended timestamp"
		);

		let mut payload_bytes = [0_u8; 50];
		let bytes_read = cursor.read(&mut payload_bytes[..]).unwrap();
		assert_eq!(bytes_read, 4, "Unexpected payload bytes read");
		assert_eq!(
			&payload_bytes[..bytes_read],
			&[5_u8, 6_u8, 7_u8, 8_u8],
			"Unexpected payload contents"
		);
	}

	#[test]
	fn type_3_chunk_for_third_message_with_all_matching_details() {
		let message1 = MessagePayload {
			timestamp: RtmpTimestamp::new(72),
			type_id: 50,
			message_stream_id: 12,
			data: Bytes::from(vec![1_u8, 2_u8, 3_u8, 4_u8]),
		};

		let message2 = MessagePayload {
			timestamp: RtmpTimestamp::new(82),
			type_id: 50,
			message_stream_id: 12,
			data: Bytes::from(vec![5_u8, 6_u8, 7_u8, 8_u8]),
		};

		let message3 = MessagePayload {
			timestamp: RtmpTimestamp::new(92),
			type_id: 50,
			message_stream_id: 12,
			data: Bytes::from(vec![9_u8, 10_u8, 11_u8, 12_u8]),
		};

		let mut serializer = ChunkSerializer::new();
		let _ = serializer.serialize(&message1, false, false).unwrap();
		let _ = serializer.serialize(&message2, false, false).unwrap();
		let packet = serializer.serialize(&message3, false, false).unwrap();

		let mut cursor = Cursor::new(packet.bytes);
		assert_eq!(cursor.read_u8().unwrap(), 6 | 0b11000000, "Unexpected csid value");

		let mut payload_bytes = [0_u8; 50];
		let bytes_read = cursor.read(&mut payload_bytes[..]).unwrap();
		assert_eq!(bytes_read, 4, "Unexpected payload bytes read");
		assert_eq!(
			&payload_bytes[..bytes_read],
			&[9_u8, 10_u8, 11_u8, 12_u8],
			"Unexpected payload contents"
		);
	}

	#[test]
	fn type_0_chunks_used_when_new_message_on_different_csid_serialized() {
		let message1 = MessagePayload {
			timestamp: RtmpTimestamp::new(72),
			type_id: 50,
			message_stream_id: 12,
			data: Bytes::from(vec![1_u8, 2_u8, 3_u8, 4_u8]),
		};

		let message2 = MessagePayload {
			timestamp: RtmpTimestamp::new(82),
			type_id: 1,
			message_stream_id: 12,
			data: Bytes::from(vec![6_u8, 7_u8, 8_u8, 9_u8]),
		};

		let mut serializer = ChunkSerializer::new();
		let _ = serializer.serialize(&message1, false, false).unwrap();
		let packet = serializer.serialize(&message2, false, false).unwrap();

		let mut cursor = Cursor::new(packet.bytes);
		assert_eq!(cursor.read_u8().unwrap(), 2, "Unexpected csid value");
		assert_eq!(
			cursor.read_u24::<BigEndian>().unwrap(),
			82,
			"Unexpected timestamp value"
		);
		assert_eq!(
			cursor.read_u24::<BigEndian>().unwrap(),
			4,
			"Unexpected message length value"
		);
		assert_eq!(cursor.read_u8().unwrap(), 1, "Unexpected type id");
		assert_eq!(
			cursor.read_u32::<LittleEndian>().unwrap(),
			12,
			"Unexpected message stream id"
		);

		let mut payload_bytes = [0_u8; 50];
		let bytes_read = cursor.read(&mut payload_bytes[..]).unwrap();
		assert_eq!(bytes_read, 4, "Unexpected payload bytes read");
		assert_eq!(
			&payload_bytes[..bytes_read],
			&[6_u8, 7_u8, 8_u8, 9_u8],
			"Unexpected payload contents"
		);
	}

	#[test]
	fn type_0_chunk_for_second_message_when_forcing_uncompressed() {
		let message1 = MessagePayload {
			timestamp: RtmpTimestamp::new(72),
			type_id: 50,
			message_stream_id: 12,
			data: Bytes::from(vec![1_u8, 2_u8, 3_u8, 4_u8]),
		};

		let message2 = MessagePayload {
			timestamp: RtmpTimestamp::new(82),
			type_id: 50,
			message_stream_id: 12,
			data: Bytes::from(vec![5_u8, 6_u8, 7_u8, 8_u8]),
		};

		let mut serializer = ChunkSerializer::new();
		let _ = serializer.serialize(&message1, false, false).unwrap();
		let packet = serializer.serialize(&message2, true, false).unwrap();

		let mut cursor = Cursor::new(packet.bytes);
		assert_eq!(cursor.read_u8().unwrap(), 6, "Unexpected csid value");
		assert_eq!(
			cursor.read_u24::<BigEndian>().unwrap(),
			82,
			"Unexpected timestamp value"
		);
		assert_eq!(
			cursor.read_u24::<BigEndian>().unwrap(),
			4,
			"Unexpected message length value"
		);
		assert_eq!(cursor.read_u8().unwrap(), 50, "Unexpected type id");
		assert_eq!(
			cursor.read_u32::<LittleEndian>().unwrap(),
			12,
			"Unexpected message stream id"
		);

		let mut payload_bytes = [0_u8; 50];
		let bytes_read = cursor.read(&mut payload_bytes[..]).unwrap();
		assert_eq!(bytes_read, 4, "Unexpected payload bytes read");
		assert_eq!(
			&payload_bytes[..bytes_read],
			&[5_u8, 6_u8, 7_u8, 8_u8],
			"Unexpected payload contents"
		);
	}

	#[test]
	fn message_split_when_payload_exceeds_max_chunk_size() {
		let mut payload = Vec::new();
		payload.extend_from_slice(&[11_u8; 75]);
		payload.extend_from_slice(&[22_u8; 25]);

		let message1 = MessagePayload {
			timestamp: RtmpTimestamp::new(72),
			type_id: 50,
			message_stream_id: 12,
			data: Bytes::from(payload.clone()),
		};

		let message2 = MessagePayload {
			timestamp: RtmpTimestamp::new(73),
			type_id: 50,
			message_stream_id: 12,
			data: Bytes::from(payload),
		};

		let mut serializer = ChunkSerializer::new();
		serializer.set_max_chunk_size(75, RtmpTimestamp::new(0)).unwrap();

		let packet = serializer.serialize(&message1, false, false).unwrap();

		let mut cursor = Cursor::new(packet.bytes);
		assert_eq!(cursor.read_u8().unwrap(), 6, "Unexpected csid value");
		assert_eq!(
			cursor.read_u24::<BigEndian>().unwrap(),
			72,
			"Unexpected timestamp value"
		);
		assert_eq!(
			cursor.read_u24::<BigEndian>().unwrap(),
			100,
			"Unexpected message length value"
		);
		assert_eq!(cursor.read_u8().unwrap(), 50, "Unexpected type id");
		assert_eq!(
			cursor.read_u32::<LittleEndian>().unwrap(),
			12,
			"Unexpected message stream id"
		);

		let mut payload_bytes = [0_u8; 75];
		let bytes_read = cursor.read(&mut payload_bytes[..]).unwrap();
		assert_eq!(bytes_read, 75, "Unexpected payload bytes read");
		assert_eq!(
			&payload_bytes[..bytes_read],
			&([11_u8; 75])[..],
			"Unexpected payload contents"
		);

		assert_eq!(cursor.read_u8().unwrap(), 6 | 0b11000000, "Unexpected 2nd csid value");
		let bytes_read = cursor.read(&mut payload_bytes[..]).unwrap();
		assert_eq!(bytes_read, 25, "Unexpected 2nd payload bytes read");
		assert_eq!(
			&payload_bytes[..bytes_read],
			&([22_u8; 25])[..],
			"Unexpected 2nd payload contents"
		);

		let packet = serializer.serialize(&message2, false, false).unwrap();
		let mut cursor = Cursor::new(packet.bytes);
		assert_eq!(cursor.read_u8().unwrap(), 6 | 0b10000000, "Unexpected csid value");
		assert_eq!(cursor.read_u24::<BigEndian>().unwrap(), 1, "Unexpected timestamp value");

		let mut payload_bytes = [0_u8; 75];
		let bytes_read = cursor.read(&mut payload_bytes[..]).unwrap();
		assert_eq!(bytes_read, 75, "Unexpected payload bytes read");
		assert_eq!(
			&payload_bytes[..bytes_read],
			&([11_u8; 75])[..],
			"Unexpected payload contents"
		);

		assert_eq!(cursor.read_u8().unwrap(), 6 | 0b11000000, "Unexpected chunk format");
		let bytes_read = cursor.read(&mut payload_bytes[..]).unwrap();
		assert_eq!(bytes_read, 25, "Unexpected 2nd payload bytes read");
		assert_eq!(
			&payload_bytes[..bytes_read],
			&([22_u8; 25])[..],
			"Unexpected 2nd payload contents"
		);
	}

	#[test]
	fn message_split_extended_timestamp() {
		let mut payload = Vec::new();
		payload.extend_from_slice(&[11_u8; 75]);
		payload.extend_from_slice(&[22_u8; 25]);

		let timestamp_value = MAX_INITIAL_TIMESTAMP + 1;
		let message1 = MessagePayload {
			timestamp: RtmpTimestamp::new(timestamp_value),
			type_id: 50,
			message_stream_id: 12,
			data: Bytes::from(payload.clone()),
		};

		let mut serializer = ChunkSerializer::new();
		serializer.set_max_chunk_size(75, RtmpTimestamp::new(0)).unwrap();

		let packet = serializer.serialize(&message1, false, false).unwrap();

		let mut cursor = Cursor::new(packet.bytes);
		assert_eq!(cursor.read_u8().unwrap(), 6, "Unexpected csid value");
		assert_eq!(
			cursor.read_u24::<BigEndian>().unwrap(),
			MAX_INITIAL_TIMESTAMP,
			"Unexpected timestamp value"
		);
		assert_eq!(
			cursor.read_u24::<BigEndian>().unwrap(),
			100,
			"Unexpected message length value"
		);
		assert_eq!(cursor.read_u8().unwrap(), 50, "Unexpected type id");
		assert_eq!(
			cursor.read_u32::<LittleEndian>().unwrap(),
			12,
			"Unexpected message stream id"
		);
		assert_eq!(
			cursor.read_u32::<BigEndian>().unwrap(),
			timestamp_value,
			"Unexpected extended timestamp value"
		);

		let mut payload_bytes = [0_u8; 75];
		let bytes_read = cursor.read(&mut payload_bytes[..]).unwrap();
		assert_eq!(bytes_read, 75, "Unexpected payload bytes read");
		assert_eq!(
			&payload_bytes[..bytes_read],
			&([11_u8; 75])[..],
			"Unexpected payload contents"
		);

		assert_eq!(cursor.read_u8().unwrap(), 6 | 0b11000000, "Unexpected 2nd csid value");
		assert_eq!(
			cursor.read_u32::<BigEndian>().unwrap(),
			timestamp_value,
			"Unexpected extended timestamp value on second chunk"
		);
		let bytes_read = cursor.read(&mut payload_bytes[..]).unwrap();
		assert_eq!(bytes_read, 25, "Unexpected 2nd payload bytes read");
		assert_eq!(
			&payload_bytes[..bytes_read],
			&([22_u8; 25])[..],
			"Unexpected 2nd payload contents"
		);
	}

	#[test]
	fn changing_size_returns_set_chunk_size_outbound_message() {
		let mut serializer = ChunkSerializer::new();
		let packet = serializer.set_max_chunk_size(75, RtmpTimestamp::new(152)).unwrap();

		let mut cursor = Cursor::new(packet.bytes);
		assert_eq!(cursor.read_u8().unwrap(), 2, "Unexpected csid value");
		assert_eq!(cursor.read_u24::<BigEndian>().unwrap(), 152, "Unexpected timestamp");
		assert_eq!(
			cursor.read_u24::<BigEndian>().unwrap(),
			4,
			"Unexpected message length value"
		);
		assert_eq!(cursor.read_u8().unwrap(), 1, "Unexpected type id");
		assert_eq!(
			cursor.read_u32::<LittleEndian>().unwrap(),
			0,
			"Unexpected message stream id"
		);
		assert_eq!(cursor.read_u32::<BigEndian>().unwrap(), 75, "Unexpected chunk size");
	}

	#[test]
	fn type_0_chunk_comes_after_droppable_packet() {
		let message1 = MessagePayload {
			timestamp: RtmpTimestamp::new(72),
			type_id: 50,
			message_stream_id: 12,
			data: Bytes::from(vec![1_u8, 2_u8, 3_u8, 4_u8]),
		};

		let message2 = MessagePayload {
			timestamp: RtmpTimestamp::new(82),
			type_id: 50,
			message_stream_id: 12,
			data: Bytes::from(vec![1_u8, 2_u8, 3_u8, 4_u8]),
		};

		let mut serializer = ChunkSerializer::new();
		let packet1 = serializer.serialize(&message1, false, true).unwrap();

		let mut cursor = Cursor::new(packet1.bytes);
		assert_eq!(cursor.read_u8().unwrap(), 6, "Unexpected csid value");
		assert_eq!(
			cursor.read_u24::<BigEndian>().unwrap(),
			72,
			"Unexpected timestamp value"
		);
		assert_eq!(
			cursor.read_u24::<BigEndian>().unwrap(),
			4,
			"Unexpected message length value"
		);
		assert_eq!(cursor.read_u8().unwrap(), 50, "Unexpected type id");
		assert_eq!(
			cursor.read_u32::<LittleEndian>().unwrap(),
			12,
			"Unexpected message stream id"
		);
		assert!(packet1.can_be_dropped, "First packet was expected to be droppable");

		let mut payload_bytes = [0_u8; 50];
		let bytes_read = cursor.read(&mut payload_bytes[..]).unwrap();
		assert_eq!(bytes_read, 4, "Unexpected payload bytes read");
		assert_eq!(
			&payload_bytes[..bytes_read],
			&message1.data[..],
			"Unexpected payload contents"
		);

		let packet2 = serializer.serialize(&message2, false, false).unwrap();
		let mut cursor = Cursor::new(packet2.bytes);
		assert_eq!(cursor.read_u8().unwrap(), 6, "Unexpected 2nd csid value");
		assert_eq!(
			cursor.read_u24::<BigEndian>().unwrap(),
			82,
			"Unexpected 2nd timestamp value"
		);
		assert_eq!(
			cursor.read_u24::<BigEndian>().unwrap(),
			4,
			"Unexpected 2nd message length value"
		);
		assert_eq!(cursor.read_u8().unwrap(), 50, "Unexpected 2nd type id");
		assert_eq!(
			cursor.read_u32::<LittleEndian>().unwrap(),
			12,
			"Unexpected 2nd message stream id"
		);
		assert!(
			!packet2.can_be_dropped,
			"Second packet was not expected to be droppable"
		);

		let mut payload_bytes = [0_u8; 50];
		let bytes_read = cursor.read(&mut payload_bytes[..]).unwrap();
		assert_eq!(bytes_read, 4, "Unexpected payload bytes read");
		assert_eq!(
			&payload_bytes[..bytes_read],
			&message1.data[..],
			"Unexpected payload contents"
		);
	}
}
