//! A peer's chunk writer for tests: Rattle's encoder with its own framing of the payload, which
//! the connection's replies and media slices are compared to.

use crate::api::{Encoder, Headers};
use crate::chunk_io::ChunkSerializationError;
use crate::messages::MessagePayload;
use crate::time::RtmpTimestamp;

fn write(wire: &Headers, data: &[u8]) -> Vec<u8> {
	let mut bytes = wire.first().to_vec();
	for (index, chunk) in data.chunks(wire.size()).enumerate() {
		if index != 0 {
			bytes.extend_from_slice(wire.continuation());
		}
		bytes.extend_from_slice(chunk);
	}
	assert_eq!(bytes.len(), wire.wire_len());
	bytes
}

/// Keeps outbound header history for one connection.
pub(crate) struct ChunkSerializer(Encoder);

impl Default for ChunkSerializer {
	fn default() -> Self {
		Self::new()
	}
}

impl ChunkSerializer {
	pub(crate) fn new() -> Self {
		Self(Encoder::new())
	}

	/// Send the returned control message before any chunks of the new size.
	pub(crate) fn set_max_chunk_size(
		&mut self,
		new_size: u32,
		time: RtmpTimestamp,
	) -> Result<Vec<u8>, ChunkSerializationError> {
		let wire = self
			.0
			.set_max_chunk(new_size, time.value)
			.ok_or(ChunkSerializationError::InvalidMaxChunkSize {
				attempted_chunk_size: new_size,
			})?;
		Ok(write(&wire, &new_size.to_be_bytes()))
	}

	/// Set `force_uncompressed` for peers that require a full type 0 header.
	pub(crate) fn serialize(
		&mut self,
		message: &MessagePayload,
		force_uncompressed: bool,
	) -> Result<Vec<u8>, ChunkSerializationError> {
		let size = message.data.len();
		let wire = self
			.0
			.encode(
				message.timestamp.value,
				message.type_id,
				message.message_stream_id,
				size,
				force_uncompressed,
			)
			.ok_or(ChunkSerializationError::MessageTooLong { size })?;
		Ok(write(&wire, &message.data))
	}
}

#[cfg(test)]
mod test;
