use bytes::{Buf, BufMut, Bytes, BytesMut};

use crate::messages::{MessageDeserializationError, RtmpMessage, UserControlEvent};
use crate::time::RtmpTimestamp;

pub(crate) fn serialize(event: UserControlEvent) -> Bytes {
	let mut data = BytesMut::with_capacity(10);
	match event {
		UserControlEvent::StreamBegin(stream_id) => write_event(&mut data, 0, stream_id),
		UserControlEvent::StreamEof(stream_id) => write_event(&mut data, 1, stream_id),
		UserControlEvent::StreamDry(stream_id) => write_event(&mut data, 2, stream_id),
		UserControlEvent::SetBufferLength {
			stream_id,
			buffer_length,
		} => {
			write_event(&mut data, 3, stream_id);
			data.put_u32(buffer_length);
		}
		UserControlEvent::StreamIsRecorded(stream_id) => write_event(&mut data, 4, stream_id),
		UserControlEvent::PingRequest(timestamp) => write_event(&mut data, 6, timestamp.value),
		UserControlEvent::PingResponse(timestamp) => write_event(&mut data, 7, timestamp.value),
		UserControlEvent::BufferEmpty(stream_id) => write_event(&mut data, 31, stream_id),
		UserControlEvent::BufferReady(stream_id) => write_event(&mut data, 32, stream_id),
	}
	data.freeze()
}

fn write_event(data: &mut BytesMut, event_id: u16, value: u32) {
	data.put_u16(event_id);
	data.put_u32(value);
}

pub(crate) fn deserialize(data: Bytes) -> Result<RtmpMessage, MessageDeserializationError> {
	let original = data.clone();
	let mut cursor = data;
	if cursor.remaining() < 2 {
		return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
	}
	let event = match cursor.get_u16() {
		0 => UserControlEvent::StreamBegin(read_u32(&mut cursor)?),
		1 => UserControlEvent::StreamEof(read_u32(&mut cursor)?),
		2 => UserControlEvent::StreamDry(read_u32(&mut cursor)?),
		3 => UserControlEvent::SetBufferLength {
			stream_id: read_u32(&mut cursor)?,
			buffer_length: read_u32(&mut cursor)?,
		},
		4 => UserControlEvent::StreamIsRecorded(read_u32(&mut cursor)?),
		6 => UserControlEvent::PingRequest(RtmpTimestamp::new(read_u32(&mut cursor)?)),
		7 => UserControlEvent::PingResponse(RtmpTimestamp::new(read_u32(&mut cursor)?)),
		31 => UserControlEvent::BufferEmpty(read_u32(&mut cursor)?),
		32 => UserControlEvent::BufferReady(read_u32(&mut cursor)?),
		// Servers send events this enum doesn't list, such as 26, FMS's SWF verification request. An
		// unknown message type doesn't end the connection, so neither does an unknown event.
		_ => {
			return Ok(RtmpMessage::Unknown {
				type_id: 4,
				data: original,
			});
		}
	};
	Ok(RtmpMessage::UserControl(event))
}

fn read_u32(data: &mut Bytes) -> std::io::Result<u32> {
	if data.remaining() < 4 {
		return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof));
	}
	Ok(data.get_u32())
}

#[cfg(test)]
mod tests {
	use bytes::Bytes;
	use std::io::ErrorKind;

	use crate::messages::{MessageDeserializationError, MessagePayload, RtmpMessage, UserControlEvent};
	use crate::time::RtmpTimestamp;

	#[test]
	fn user_control_events_round_trip_with_known_wire_bytes() {
		let header_timestamp = RtmpTimestamp::new(55);
		let message_stream_id = 52;
		for (value, buffer_length) in [(0_u32, 0_u32), (0x8123_4567, 0xfedc_ba98)] {
			let value_bytes = value.to_be_bytes();
			let buffer_bytes = [value_bytes, buffer_length.to_be_bytes()].concat();
			let timestamp = RtmpTimestamp::new(value);
			let cases: [(u16, UserControlEvent, &[u8]); 9] = [
				(0, UserControlEvent::StreamBegin(value), &value_bytes),
				(1, UserControlEvent::StreamEof(value), &value_bytes),
				(2, UserControlEvent::StreamDry(value), &value_bytes),
				(
					3,
					UserControlEvent::SetBufferLength {
						stream_id: value,
						buffer_length,
					},
					&buffer_bytes,
				),
				(4, UserControlEvent::StreamIsRecorded(value), &value_bytes),
				(6, UserControlEvent::PingRequest(timestamp), &value_bytes),
				(7, UserControlEvent::PingResponse(timestamp), &value_bytes),
				(31, UserControlEvent::BufferEmpty(value), &value_bytes),
				(32, UserControlEvent::BufferReady(value), &value_bytes),
			];

			for (event_id, event, fields) in cases {
				let message = RtmpMessage::UserControl(event);
				let expected = Bytes::from([event_id.to_be_bytes().as_slice(), fields].concat());
				let payload = message
					.clone()
					.into_message_payload(header_timestamp, message_stream_id)
					.unwrap();
				assert_eq!(payload.type_id, 4);
				assert_eq!(payload.timestamp, header_timestamp);
				assert_eq!(payload.message_stream_id, message_stream_id);
				assert_eq!(payload.data, expected, "{message:?}");
				assert_eq!(payload.to_rtmp_message().unwrap(), message);

				for len in 0..expected.len() {
					let truncated = MessagePayload {
						data: expected.slice(..len),
						..payload
					};
					assert!(
						matches!(
							truncated.to_rtmp_message(),
							Err(MessageDeserializationError::Io(error)) if error.kind() == ErrorKind::UnexpectedEof
						),
						"accepted truncated {message:?} with {len} bytes"
					);
				}
			}
		}
	}

	#[test]
	fn unknown_events_keep_their_bytes() {
		for event_id in [5_u16, 26, 27, 33, u16::MAX] {
			let data = Bytes::from([event_id.to_be_bytes().as_slice(), &[1, 2, 3, 4]].concat());
			let payload = MessagePayload {
				type_id: 4,
				data: data.clone(),
				..MessagePayload::new()
			};
			assert_eq!(
				payload.to_rtmp_message().unwrap(),
				RtmpMessage::Unknown { type_id: 4, data }
			);
		}
	}
}
