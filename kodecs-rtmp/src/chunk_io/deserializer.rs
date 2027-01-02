use crate::api::Assembler;
use crate::chunk_io::ChunkDeserializationError;
use crate::messages::MessagePayload;
use crate::time::RtmpTimestamp;
use bytes::{Buf, Bytes, BytesMut};

const MAX_CHUNK_STREAMS: usize = 256;
// Four maximal 24-bit messages fit. The decoder charges declared lengths against the same budget.
const MAX_ASSEMBLY_BYTES: usize = 64 * 1024 * 1024;
const MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;

/// Rattle owns chunk history, reservations and the bytes of unfinished messages. Rust owns the
/// input and the whole messages, so payloads can share them with the caller.
pub(crate) struct ChunkDeserializer {
	pub(crate) assembler: Assembler,
	/// Unread input. Dropped on a fatal error, which refuses any more.
	buffer: Option<BytesMut>,
}

impl Default for ChunkDeserializer {
	fn default() -> Self {
		Self::new()
	}
}

impl ChunkDeserializer {
	pub(crate) fn new() -> Self {
		Self {
			assembler: Assembler::new(),
			buffer: Some(BytesMut::with_capacity(4096)),
		}
	}

	/// Pass each byte once. After a message, apply any Set Chunk Size or Abort
	/// before draining buffered input with an empty slice. After None, supply more bytes.
	/// Single-chunk messages share the input buffer. Copy long-lived payloads
	/// (e.g. a cached keyframe) to release its backing storage.
	pub(crate) fn get_next_message(
		&mut self,
		bytes: &[u8],
	) -> Result<Option<MessagePayload>, ChunkDeserializationError> {
		let result = self.push(bytes).and_then(|()| self.read_message());
		if result.is_err() {
			self.assembler.poison();
			self.buffer = None;
		}
		result
	}

	/// Check the connection budget before copying any new input.
	pub(crate) fn push(&mut self, bytes: &[u8]) -> Result<(), ChunkDeserializationError> {
		let buffer = self.buffer.as_mut().ok_or(ChunkDeserializationError::Poisoned)?;
		if !crate::api::input_room(buffer.len(), bytes.len()) {
			return Err(ChunkDeserializationError::InputLimit);
		}
		buffer.extend_from_slice(bytes);
		Ok(())
	}

	fn read_message(&mut self) -> Result<Option<MessagePayload>, ChunkDeserializationError> {
		let buffer = self.buffer.as_mut().ok_or(ChunkDeserializationError::Poisoned)?;
		while let Some(run) = self.assembler.next(buffer)? {
			let end = self.assembler.consumed();
			let data = if run.is_direct() {
				buffer.advance(run.start());
				buffer.split_to(end - run.start()).freeze()
			} else {
				let whole = self.assembler.collect(&run, &buffer[run.start()..end])?;
				buffer.advance(end);
				let Some(data) = whole else { continue };
				Bytes::from(data)
			};
			return Ok(Some(MessagePayload {
				timestamp: RtmpTimestamp::new(run.timestamp()),
				type_id: run.kind(),
				message_stream_id: run.stream(),
				data,
			}));
		}
		Ok(None)
	}

	pub(crate) fn set_max_chunk_size(&mut self, chunk_size: usize) -> Result<(), ChunkDeserializationError> {
		self.assembler
			.set_max_chunk(chunk_size)
			.then_some(())
			.ok_or(ChunkDeserializationError::InvalidMaxChunkSize { chunk_size })
	}

	#[cfg(test)]
	fn assemblies(&self) -> impl Iterator<Item = (u32, usize, &[u8], usize)> {
		self.assembler.assemblies()
	}

	pub(crate) fn assert_bounded(&self) {
		assert!(
			self.buffer
				.as_ref()
				.is_none_or(|buffer| buffer.len() <= MAX_INPUT_BYTES)
		);
		self.assembler.assert_bounded();
	}
}

impl Assembler {
	/// Each incomplete message's chunk stream, declared length and bytes.
	fn assemblies(&self) -> impl Iterator<Item = (u32, usize, &[u8], usize)> {
		(0..self.stream_count()).filter_map(|index| {
			let (csid, length, received) = self.stream_info(index).unwrap();
			let (data, capacity) = self.part(index).unwrap_or_default();
			assert_eq!(received, data.len(), "the decoder lost track of its bytes");
			assert!(!data.is_empty() || capacity == 0, "an empty assembly kept its buffer");
			(length != 0).then_some((csid, length, data, capacity))
		})
	}

	pub(crate) fn assert_bounded(&self) {
		assert!(self.stream_count() <= MAX_CHUNK_STREAMS);
		let mut charged = 0;
		for (_, length, data, capacity) in self.assemblies() {
			assert!(data.len() < length, "a complete message stayed buffered");
			assert!(capacity <= length);
			charged += length;
		}
		assert_eq!(charged, self.charged(), "assemblies disagree with their charge");
		assert!(charged <= MAX_ASSEMBLY_BYTES);
		assert!(self.part(self.stream_count()).is_none());
	}
}

#[cfg(test)]
mod test;
