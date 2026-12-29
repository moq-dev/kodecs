use crate::api::{ChunkError, Decoder, Run};
use crate::chunk_io::ChunkDeserializationError;
use crate::messages::MessagePayload;
use crate::time::RtmpTimestamp;
use bytes::{Buf, Bytes, BytesMut};
use std::mem;

#[cfg(any(test, feature = "fuzz"))]
const MAX_CHUNK_STREAMS: usize = 256;
// Four maximal 24-bit messages fit. The decoder charges declared lengths against the same budget.
const MAX_ASSEMBLY_BYTES: usize = 64 * 1024 * 1024;
#[cfg(any(test, feature = "fuzz"))]
const MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;

/// Keep one released frame per power-of-two size class. The 24-bit message
/// length bounds the largest index at 24. Smaller frames cannot evict a
/// keyframe, and a slightly larger or smaller keyframe can reuse its storage.
#[derive(Default)]
struct Slabs {
	idle: Vec<Bytes>,
	/// Idle capacity plus the part of active slabs above their declared lengths.
	extra: usize,
}

impl Slabs {
	fn take(&mut self, length: usize) -> BytesMut {
		let size = length.next_power_of_two();
		let Some(idle) = self.idle.get_mut(size.ilog2() as usize).filter(|b| !b.is_empty()) else {
			return BytesMut::new();
		};
		self.extra -= size;
		// A caller or a downstream viewer may still hold the previous frame.
		let Ok(mut slab) = mem::take(idle).try_into_mut() else {
			return BytesMut::new();
		};
		debug_assert_eq!(slab.capacity(), size);
		self.extra += size - length;
		slab.clear();
		slab
	}

	fn finish(&mut self, data: BytesMut) -> Bytes {
		let size = data.capacity();
		self.extra -= size - data.len();
		let data = data.freeze();
		// At the memory limit we may have had room only for an exact fit.
		if size.is_power_of_two() {
			let index = size.ilog2() as usize;
			if self.idle.len() <= index {
				self.idle.resize_with(index + 1, Bytes::new);
			}
			if self.idle[index].is_empty() {
				self.extra += size;
			}
			self.idle[index] = data.clone();
		}
		data
	}
}

/// Rattle owns chunk history, reservations and where each payload lies in the input.
/// Rust owns the bytes, so payloads can share them with the caller.
pub(crate) struct ChunkDeserializer {
	decoder: Decoder,
	/// Unread input. Dropped on a fatal error, which refuses any more.
	buffer: Option<BytesMut>,
	/// What came of each chunk stream's incomplete message, by [`Run::index`].
	assemblies: Vec<BytesMut>,
	slabs: Slabs,
}

impl Default for ChunkDeserializer {
	fn default() -> Self {
		Self::new()
	}
}

impl ChunkDeserializer {
	pub(crate) fn new() -> Self {
		Self {
			decoder: Decoder::new(),
			buffer: Some(BytesMut::with_capacity(4096)),
			assemblies: Vec::new(),
			slabs: Slabs::default(),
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
			self.decoder.poison();
			self.buffer = None;
			self.assemblies = Vec::new();
			self.slabs = Slabs::default();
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
		while let Some(run) = self.decoder.next(buffer)? {
			let end = self.decoder.consumed();
			let data = if run.is_direct() {
				buffer.advance(run.start());
				buffer.split_to(end - run.start()).freeze()
			} else {
				// The decoder has already released the reservation of a complete message.
				let reserved = self.decoder.charged() + if run.is_complete() { run.length() } else { 0 };
				let index = run.index();
				if self.assemblies.len() <= index {
					self.assemblies.resize_with(index + 1, BytesMut::new);
				}
				if self.assemblies[index].is_empty() {
					// The declaration fits. Discard cached capacity before it could
					// deny a legitimate reservation.
					if self.slabs.extra > MAX_ASSEMBLY_BYTES - reserved {
						self.slabs = Slabs::default();
						trim(&self.decoder, &mut self.assemblies);
					}
					self.assemblies[index] = self.slabs.take(run.length());
				}
				let data = &mut self.assemblies[index];
				append(
					data,
					&run,
					&buffer[run.start()..end],
					&mut self.slabs,
					MAX_ASSEMBLY_BYTES - reserved,
				);
				buffer.advance(end);
				if !run.is_complete() {
					continue;
				}
				self.slabs.finish(mem::take(data))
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
		self.decoder
			.set_max_chunk(chunk_size)
			.then_some(())
			.ok_or(ChunkDeserializationError::InvalidMaxChunkSize { chunk_size })
	}

	/// Discard an incomplete payload but retain header history.
	pub(crate) fn abort(&mut self, csid: u32) {
		let charged = self.decoder.charged();
		if let Some(index) = self.decoder.abort(csid) {
			let length = charged - self.decoder.charged();
			let data = mem::take(&mut self.assemblies[index]);
			self.slabs.extra -= data.capacity().saturating_sub(length);
		}
	}

	/// Each incomplete message's chunk stream, declared length and bytes.
	#[cfg(any(test, feature = "fuzz"))]
	fn assemblies(&self) -> impl Iterator<Item = (u32, usize, &BytesMut)> {
		self.assemblies.iter().enumerate().filter_map(|(index, data)| {
			let (csid, length, received) = self.decoder.stream_info(index).unwrap();
			assert_eq!(received, data.len(), "the decoder lost track of its bytes");
			(length != 0).then_some((csid, length, data))
		})
	}

	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self) {
		assert!(
			self.buffer
				.as_ref()
				.is_none_or(|buffer| buffer.len() <= MAX_INPUT_BYTES)
		);
		assert!(self.decoder.stream_count() <= MAX_CHUNK_STREAMS);
		assert!(self.assemblies.len() <= self.decoder.stream_count());
		let mut charged = 0;
		let mut extra = 0;
		for (index, slab) in self.slabs.idle.iter().enumerate() {
			if !slab.is_empty() {
				assert_eq!(slab.len().next_power_of_two(), 1 << index);
				extra += 1 << index;
			}
		}
		for data in &self.assemblies {
			assert!(!data.is_empty() || data.capacity() == 0);
		}
		for (_, length, data) in self.assemblies() {
			assert!(data.len() < length, "a complete message stayed buffered");
			assert!(data.capacity() <= length.next_power_of_two());
			charged += length;
			extra += data.capacity().saturating_sub(length);
		}
		assert_eq!(charged, self.decoder.charged(), "assemblies disagree with their charge");
		assert_eq!(extra, self.slabs.extra);
		assert!(charged + extra <= MAX_ASSEMBLY_BYTES);
	}
}

/// Make room for declared lengths even when other streams borrowed
/// oversized slabs. Only copy bytes that peers actually sent.
fn trim(decoder: &Decoder, assemblies: &mut [BytesMut]) {
	for (index, data) in assemblies.iter_mut().enumerate().filter(|(_, data)| !data.is_empty()) {
		let (_, length, _) = decoder.stream_info(index).expect("an assembly has a chunk stream");
		if data.capacity() > length {
			// A slab grown from input is already more than half full. Give
			// it its exact charge so the next chunk cannot trigger another
			// growth and trim. A recycled slab may hold only one chunk.
			// In that case require twice as much input before growing again.
			let mut tight = BytesMut::with_capacity(length.min(2 * data.len()));
			tight.extend_from_slice(data);
			*data = tight;
		}
	}
}

/// Copy a run's payload without the headers between its chunks.
fn append(data: &mut BytesMut, run: &Run, bytes: &[u8], slabs: &mut Slabs, available: usize) {
	let (size, gap, length) = (run.size(), run.gap(), run.length());
	let mut rest = bytes;
	loop {
		let (chunk, after) = rest.split_at(rest.len().min(size));
		let needed = data.len() + chunk.len();
		if needed > data.capacity() {
			// Grow from received bytes only. Charge any rounding past the
			// declaration, falling back to its exact size under pressure.
			let rounded = needed.next_power_of_two();
			let extra = rounded.saturating_sub(length);
			let capacity = if extra <= available - slabs.extra {
				slabs.extra += extra;
				rounded
			} else {
				length
			};
			let mut slab = BytesMut::with_capacity(capacity);
			slab.extend_from_slice(data);
			*data = slab;
		}
		data.extend_from_slice(chunk);
		if after.is_empty() {
			break;
		}
		rest = &after[gap..];
	}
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
