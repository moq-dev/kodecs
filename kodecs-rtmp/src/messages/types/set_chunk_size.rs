use bytes::{Buf, Bytes};

use crate::messages::RtmpMessage;
use crate::messages::{MessageDeserializationError, MessageSerializationError};

use crate::chunk_io::MAX_CHUNK_SIZE;

pub(crate) fn serialize(size: u32) -> Result<Bytes, MessageSerializationError> {
	if !(1..=MAX_CHUNK_SIZE).contains(&size) {
		return Err(MessageSerializationError::InvalidChunkSize);
	}

	Ok(Bytes::copy_from_slice(&size.to_be_bytes()))
}

pub(crate) fn deserialize(data: Bytes) -> Result<RtmpMessage, MessageDeserializationError> {
	let mut cursor = data;
	if cursor.remaining() < 4 {
		return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
	}
	let size = cursor.get_u32();

	if !(1..=MAX_CHUNK_SIZE).contains(&size) {
		return Err(MessageDeserializationError::InvalidMessageFormat);
	}

	Ok(RtmpMessage::SetChunkSize { size })
}

#[cfg(test)]
mod tests {
	use super::{deserialize, serialize};
	use bytes::Bytes;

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
}
