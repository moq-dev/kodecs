use byteorder::{BigEndian, ReadBytesExt};
use bytes::Bytes;
use std::io::Cursor;

use crate::messages::RtmpMessage;
use crate::messages::{MessageDeserializationError, MessageSerializationError};

use crate::chunk_io::MAX_CHUNK_SIZE;

pub fn serialize(size: u32) -> Result<Bytes, MessageSerializationError> {
	if !(1..=MAX_CHUNK_SIZE).contains(&size) {
		return Err(MessageSerializationError::InvalidChunkSize);
	}

	Ok(Bytes::copy_from_slice(&size.to_be_bytes()))
}

pub fn deserialize(data: Bytes) -> Result<RtmpMessage, MessageDeserializationError> {
	let mut cursor = Cursor::new(data);
	let size = cursor.read_u32::<BigEndian>()?;

	if !(1..=MAX_CHUNK_SIZE).contains(&size) {
		return Err(MessageDeserializationError::InvalidMessageFormat);
	}

	Ok(RtmpMessage::SetChunkSize { size })
}

#[cfg(test)]
mod tests {
	use super::{deserialize, serialize};
	use byteorder::{BigEndian, WriteBytesExt};
	use bytes::Bytes;
	use std::io::Cursor;

	use crate::messages::RtmpMessage;

	#[test]
	fn message_and_chunk_codecs_agree_on_the_size_range() {
		use crate::chunk_io::{ChunkDeserializer, ChunkSerializer};
		use crate::time::RtmpTimestamp;

		for size in [0, 1, 0x7fff_ffff, 0x8000_0000, u32::MAX] {
			let valid = (1..=0x7fff_ffff).contains(&size);
			assert_eq!(serialize(size).is_ok(), valid);
			assert_eq!(deserialize(Bytes::copy_from_slice(&size.to_be_bytes())).is_ok(), valid);
			assert_eq!(
				ChunkDeserializer::new().set_max_chunk_size(size as usize).is_ok(),
				valid
			);
			assert_eq!(
				ChunkSerializer::new()
					.set_max_chunk_size(size, RtmpTimestamp::new(0))
					.is_ok(),
				valid
			);
		}
	}

	#[test]
	fn can_serialize_message() {
		let size = 523;

		let mut cursor = Cursor::new(Vec::new());
		cursor.write_u32::<BigEndian>(size).unwrap();
		let expected = cursor.into_inner();

		let raw_message = serialize(size).unwrap();

		assert_eq!(&raw_message[..], &expected[..]);
	}

	#[test]
	fn can_deserialize_message() {
		let size = 532;
		let mut cursor = Cursor::new(Vec::new());
		cursor.write_u32::<BigEndian>(size).unwrap();

		let bytes = Bytes::from(cursor.into_inner());
		let result = deserialize(bytes).unwrap();
		let expected = RtmpMessage::SetChunkSize { size };
		assert_eq!(result, expected);
	}
}
