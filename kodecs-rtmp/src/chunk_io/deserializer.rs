use crate::api::{Assembler, ChunkError, Slab, Whole};
use crate::chunk_io::ChunkDeserializationError;
use crate::messages::MessagePayload;
use crate::time::RtmpTimestamp;
use bytes::{Buf, Bytes, BytesMut};
use std::mem;

#[cfg(any(test, feature = "fuzz"))]
const MAX_CHUNK_STREAMS: usize = 256;
// Four maximal 24-bit messages fit. The decoder charges declared lengths against the same budget.
#[cfg(any(test, feature = "fuzz"))]
const MAX_ASSEMBLY_BYTES: usize = 64 * 1024 * 1024;
#[cfg(any(test, feature = "fuzz"))]
const MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;

/// Rattle owns chunk history, reservations and the bytes of unfinished messages. Rust owns the
/// input and the whole messages, so payloads can share them with the caller.
pub(crate) struct ChunkDeserializer {
	pub(crate) assembler: Assembler,
	/// Unread input. Dropped on a fatal error, which refuses any more.
	buffer: Option<BytesMut>,
	/// The last message of each power-of-two size, where Rattle says. Smaller frames cannot evict
	/// a keyframe, and a slightly larger or smaller keyframe can reuse its storage.
	released: Vec<Bytes>,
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
			released: Vec::new(),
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
			self.released = Vec::new();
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
				let spare = match self.assembler.slab(&run)? {
					Slab::Keep => Vec::new(),
					Slab::Clear => {
						self.released.clear();
						Vec::new()
					}
					Slab::Reuse(place) => reclaim(&mut self.released[place]),
				};
				let whole = self.assembler.append(&run, &buffer[run.start()..end], spare)?;
				buffer.advance(end);
				let Some(Whole { data, slab }) = whole else {
					continue;
				};
				let data = Bytes::from(data);
				if let Some(place) = slab {
					if self.released.len() <= place {
						self.released.resize_with(place + 1, Bytes::new);
					}
					self.released[place] = data.clone();
				}
				data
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

	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn set_max_chunk_size(&mut self, chunk_size: usize) -> Result<(), ChunkDeserializationError> {
		self.assembler
			.set_max_chunk(chunk_size)
			.then_some(())
			.ok_or(ChunkDeserializationError::InvalidMaxChunkSize { chunk_size })
	}

	/// Each incomplete message's chunk stream, declared length and bytes.
	#[cfg(any(test, feature = "fuzz"))]
	fn assemblies(&self) -> impl Iterator<Item = (u32, usize, &[u8], usize)> {
		(0..self.assembler.stream_count()).filter_map(|index| {
			let (csid, length, received) = self.assembler.stream_info(index).unwrap();
			let (data, capacity) = self.assembler.part(index).unwrap_or_default();
			assert_eq!(received, data.len(), "the decoder lost track of its bytes");
			assert!(!data.is_empty() || capacity == 0, "an empty assembly kept its buffer");
			(length != 0).then_some((csid, length, data, capacity))
		})
	}

	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self) {
		assert!(
			self.buffer
				.as_ref()
				.is_none_or(|buffer| buffer.len() <= MAX_INPUT_BYTES)
		);
		assert!(self.assembler.stream_count() <= MAX_CHUNK_STREAMS);
		let mut charged = 0;
		let mut extra = 0;
		for (place, data) in self.released.iter().enumerate() {
			if !data.is_empty() {
				assert_eq!(data.len().next_power_of_two(), 1 << place);
				extra += 1 << place;
			}
		}
		for (_, length, data, capacity) in self.assemblies() {
			assert!(data.len() < length, "a complete message stayed buffered");
			assert!(capacity <= length.next_power_of_two());
			charged += length;
			extra += capacity.saturating_sub(length);
		}
		assert_eq!(
			charged,
			self.assembler.charged(),
			"assemblies disagree with their charge"
		);
		assert_eq!(extra, self.assembler.extra());
		assert!(charged + extra <= MAX_ASSEMBLY_BYTES);
	}
}

/// The storage of a released message, unless a caller or a downstream viewer still holds it.
fn reclaim(released: &mut Bytes) -> Vec<u8> {
	let Ok(mut data) = mem::take(released).try_into_mut() else {
		return Vec::new();
	};
	// An empty buffer moves back into a vector without a copy.
	data.clear();
	data.into()
}

impl From<ChunkError> for ChunkDeserializationError {
	fn from(error: ChunkError) -> Self {
		match error {
			ChunkError::NoPreviousChunk(csid) => Self::NoPreviousChunkOnStream { csid },
			ChunkError::ChunkStreamLimit => Self::ChunkStreamLimit,
			ChunkError::AssemblyLimit => Self::AssemblyLimit,
			ChunkError::InputLimit => Self::InputLimit,
			ChunkError::InconsistentMessage(csid) => Self::InconsistentMessage { csid },
			ChunkError::Poisoned => Self::Poisoned,
			ChunkError::OutOfMemory => Self::OutOfMemory,
		}
	}
}

#[cfg(test)]
mod test;
