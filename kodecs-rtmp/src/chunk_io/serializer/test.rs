use super::*;
use crate::chunk_io::ChunkDeserializer;
use crate::time::RtmpTimestamp;
use bytes::Bytes;
use std::io::{Cursor, Read};
fn read_exact<const N: usize>(cursor: &mut Cursor<Vec<u8>>) -> [u8; N] {
	let mut bytes = [0; N];
	cursor.read_exact(&mut bytes).unwrap();
	bytes
}
fn read_u8(cursor: &mut Cursor<Vec<u8>>) -> u8 {
	read_exact::<1>(cursor)[0]
}
fn read_u24_be(cursor: &mut Cursor<Vec<u8>>) -> u32 {
	{
		let b = read_exact::<3>(cursor);
		u32::from_be_bytes([0, b[0], b[1], b[2]])
	}
}
fn read_u32_be(cursor: &mut Cursor<Vec<u8>>) -> u32 {
	u32::from_be_bytes(read_exact(cursor))
}
fn read_u32_le(cursor: &mut Cursor<Vec<u8>>) -> u32 {
	u32::from_le_bytes(read_exact(cursor))
}

#[test]
fn round_trip_preserves_every_message_at_chunk_boundaries() {
	for size in [1, 2, 128] {
		let mut serializer = ChunkSerializer::new();
		let mut receiver = ChunkDeserializer::new();
		let control = serializer.set_max_chunk_size(size, RtmpTimestamp::new(0)).unwrap();
		let control = receiver.get_next_message(&control).unwrap().unwrap();
		assert_eq!(control.to_rtmp_message().unwrap(), RtmpMessage::SetChunkSize { size });
		receiver.set_max_chunk_size(size as usize).unwrap();
		for (index, len) in [0, 0, size - 1, size, size + 1, 0].into_iter().enumerate() {
			let message = MessagePayload {
				timestamp: RtmpTimestamp::new(index as u32),
				type_id: 18,
				message_stream_id: 1,
				data: Bytes::from(vec![index as u8; len as usize]),
			};
			let packet = serializer.serialize(&message, false).unwrap();
			assert_eq!(receiver.get_next_message(&packet).unwrap(), Some(message));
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
	assert!(serializer.serialize(&payload, false).unwrap().len() > 300);
}

/// Each message's header compresses against the previous chunk on its chunk stream.
#[test]
fn header_format_follows_the_previous_chunk() {
	#[rustfmt::skip]
	let cases = [
		// First message on its chunk stream: type 0.
		(72, 50, &[1, 2, 3, 4][..], false, &[0x06, 0, 0, 72, 0, 0, 4, 50, 12, 0, 0, 0, 1, 2, 3, 4][..]),
		// New length and type: type 1.
		(82, 51, &[1, 2, 3], false, &[0x46, 0, 0, 10, 0, 0, 3, 51, 1, 2, 3]),
		// Same delta: type 3.
		(92, 51, &[5, 6, 7], false, &[0xc6, 5, 6, 7]),
		// New delta: type 2.
		(100, 51, &[8, 9, 10], false, &[0x86, 0, 0, 8, 8, 9, 10]),
		// Another chunk stream starts with type 0.
		(110, 1, &[0, 0, 0, 1], false, &[0x02, 0, 0, 110, 0, 0, 4, 1, 12, 0, 0, 0, 0, 0, 0, 1]),
		// Forced uncompressed.
		(120, 51, &[1, 2, 3], true, &[0x06, 0, 0, 120, 0, 0, 3, 51, 12, 0, 0, 0, 1, 2, 3]),
		// Compressed against the forced one.
		(130, 51, &[1, 2, 3], false, &[0x86, 0, 0, 10, 1, 2, 3]),
		// Extended deltas and timestamps for types 2, 0, and 1.
		(16777346, 51, &[1, 2, 3], false, &[0x86, 0xff, 0xff, 0xff, 1, 0, 0, 0, 1, 2, 3]),
		(16777216, 9, &[1], false, &[0x04, 0xff, 0xff, 0xff, 0, 0, 1, 9, 12, 0, 0, 0, 1, 0, 0, 0, 1]),
		(33554432, 9, &[1, 2], false, &[0x44, 0xff, 0xff, 0xff, 0, 0, 2, 9, 1, 0, 0, 0, 1, 2]),
	];
	let mut serializer = ChunkSerializer::new();
	for (timestamp, type_id, data, force_uncompressed, expected) in cases {
		let message = MessagePayload {
			timestamp: RtmpTimestamp::new(timestamp),
			type_id,
			message_stream_id: 12,
			data: Bytes::copy_from_slice(data),
		};
		let packet = serializer.serialize(&message, force_uncompressed).unwrap();
		assert_eq!(packet, expected, "timestamp {timestamp}");
	}
}

#[test]
fn backward_timestamps_use_full_headers_and_round_trip() {
	for (first_timestamp, second_timestamp) in [(1000, 967), (1000, 0), (5, u32::MAX - 15)] {
		let mut serializer = ChunkSerializer::new();
		let mut deserializer = ChunkDeserializer::new();
		for (timestamp, value) in [(first_timestamp, 1), (second_timestamp, 2)] {
			let message = MessagePayload {
				timestamp: RtmpTimestamp::new(timestamp),
				type_id: 9,
				message_stream_id: 1,
				data: Bytes::from(vec![value]),
			};
			let packet = serializer.serialize(&message, false).unwrap();
			if timestamp == second_timestamp {
				assert_eq!(packet[0], 0x04, "backward timestamp used a compressed header");
				if second_timestamp < MAX_INITIAL_TIMESTAMP {
					assert_eq!(&packet[1..4], &second_timestamp.to_be_bytes()[1..]);
					assert_eq!(packet.len(), 13, "backward timestamp emitted an extended delta");
				} else {
					assert_eq!(&packet[1..4], &MAX_INITIAL_TIMESTAMP.to_be_bytes()[1..]);
					assert_eq!(&packet[12..16], &second_timestamp.to_be_bytes());
				}
			}
			assert_eq!(deserializer.get_next_message(&packet).unwrap(), Some(message));
		}
	}
}

#[test]
fn type_zero_followed_by_equal_delta_uses_type_two_once() {
	let mut serializer = ChunkSerializer::new();
	let mut deserializer = ChunkDeserializer::new();
	let mut packets = Vec::new();
	for (timestamp, value) in [(20, 1), (40, 2), (60, 3)] {
		let message = MessagePayload {
			timestamp: RtmpTimestamp::new(timestamp),
			type_id: 18,
			message_stream_id: 1,
			data: Bytes::from(vec![value]),
		};
		let packet = serializer.serialize(&message, false).unwrap();
		packets.push(packet.clone());
		assert_eq!(deserializer.get_next_message(&packet).unwrap(), Some(message));
	}

	assert_eq!(
		packets.iter().map(|packet| packet[0]).collect::<Vec<_>>(),
		[0x03, 0x83, 0xc3]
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

	let packet = serializer.serialize(&message1, false).unwrap();

	let mut cursor = Cursor::new(packet);
	assert_eq!(read_u8(&mut cursor), 6, "Unexpected csid value");
	assert_eq!(
		read_u24_be(&mut cursor),
		MAX_INITIAL_TIMESTAMP,
		"Unexpected timestamp value"
	);
	assert_eq!(read_u24_be(&mut cursor), 100, "Unexpected message length value");
	assert_eq!(read_u8(&mut cursor), 50, "Unexpected type id");
	assert_eq!(read_u32_le(&mut cursor), 12, "Unexpected message stream id");
	assert_eq!(
		read_u32_be(&mut cursor),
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

	assert_eq!(read_u8(&mut cursor), 6 | 0b11000000, "Unexpected 2nd csid value");
	assert_eq!(
		read_u32_be(&mut cursor),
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

/// Continuations are type 3 even when the first chunk is forced uncompressed, so the peer
/// appends them to the message instead of starting another.
#[test]
fn forced_uncompressed_continuations_are_type_3() {
	let mut serializer = ChunkSerializer::new();
	let message = MessagePayload {
		timestamp: RtmpTimestamp::new(5),
		type_id: 9,
		message_stream_id: 1,
		data: Bytes::from(vec![7; 300]),
	};
	let packet = serializer.serialize(&message, true).unwrap();
	assert_eq!(packet.len(), 12 + 300 + 2);
	assert_eq!(packet[0], 0x04);
	assert_eq!(packet[12 + 128], 0xc4);
	assert_eq!(packet[12 + 128 + 1 + 128], 0xc4);
	let mut deserializer = ChunkDeserializer::new();
	assert_eq!(deserializer.get_next_message(&packet).unwrap(), Some(message));
}

#[test]
fn too_long_messages_report_their_length() {
	let message = MessagePayload {
		data: Bytes::from(vec![0; MAX_MESSAGE_LENGTH + 1]),
		..MessagePayload::new()
	};
	assert!(matches!(
		ChunkSerializer::new().serialize(&message, false),
		Err(ChunkSerializationError::MessageTooLong { size }) if size == MAX_MESSAGE_LENGTH + 1
	));
}
