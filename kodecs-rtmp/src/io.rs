use crate::time::RtmpTimestamp;
use crate::{Error, api};
use bytes::{Buf, Bytes};
use std::io::IoSlice;

/// The maximum number of protocol-reply bytes that may wait to be sent.
#[cfg(any(test, feature = "fuzz"))]
pub(crate) const MAX_REPLY_BYTES: usize = 256 * 1024;
/// The maximum number of peer bytes retained before they are decoded.
#[cfg(test)]
const MAX_INPUT_BYTES: usize = 64 * 1024 * 1024;

/// A connection's bytes in both directions, the handshake included.
///
/// Every state of a connection carries it and hands it to the next, so a message read halfway
/// and bytes not yet written survive the change. After each socket event:
///
/// 1. Write [`outgoing_slices`](Self::outgoing_slices) to the socket and report how much went with
///    [`sent`](Self::sent).
/// 2. While [`wants_read`](Self::wants_read), read the socket into [`read`](Self::read), then
///    poll the state that holds this until it has nothing more.
///
/// A peer that never reads the replies it asks for therefore stalls instead of growing memory.
pub struct Io {
	pub(crate) core: api::Transport,
	media: Media,
}

impl Error {
	pub(crate) fn blocked(block: api::Blocked) -> Self {
		match block {
			api::Blocked::OutOfMemory => Self::OutOfMemory,
			api::Blocked::TooLong(size) => Self::MessageTooLong { size },
			api::Blocked::Ended => Self::Ended,
			api::Blocked::Closed => Self::Closed,
			api::Blocked::Unpolled => Self::Unpolled,
			api::Blocked::Unsent => Self::Unsent,
			api::Blocked::Replies => Self::Limit(crate::Limit::PendingReplies),
		}
	}
}

/// Shared byte handles only. Vacancies form a free list, so a slot can
/// outlive any number of replies and be reused in any order.
#[derive(Default)]
struct Media {
	// Draining one frame at a time needs no allocation for byte handles.
	first: Option<Bytes>,
	slots: Vec<Slot>,
	free: usize,
}

enum Slot {
	Live(Bytes),
	Free(usize),
}

impl Media {
	fn reserve(&mut self) -> Result<usize, Error> {
		if self.first.is_none() {
			return Ok(0);
		}
		if self.free == self.slots.len() {
			self.slots.try_reserve(1).map_err(|_| Error::OutOfMemory)?;
		}
		Ok(self.free + 1)
	}

	fn insert(&mut self, data: Bytes) {
		if self.first.is_none() {
			self.first = Some(data);
		} else if self.free == self.slots.len() {
			self.slots.push(Slot::Live(data));
			self.free = self.slots.len();
		} else {
			let slot = &mut self.slots[self.free];
			let Slot::Free(next) = *slot else {
				unreachable!("occupied media slot")
			};
			self.free = next;
			*slot = Slot::Live(data);
		}
	}

	fn release(&mut self, slot: usize) {
		if slot == 0 {
			self.first = None;
		} else {
			self.slots[slot - 1] = Slot::Free(self.free);
			self.free = slot - 1;
		}
	}

	fn get(&self, slot: usize) -> &Bytes {
		if slot == 0 {
			return self.first.as_ref().expect("released media slot");
		}
		let Slot::Live(data) = &self.slots[slot - 1] else {
			unreachable!("released media slot")
		};
		data
	}
}

impl Io {
	pub(crate) fn server(seed: [u8; 32]) -> Self {
		Self::new(seed, false, false)
	}

	pub(crate) fn client(seed: [u8; 32]) -> Self {
		Self::new(seed, true, false)
	}

	#[cfg(test)]
	pub(crate) fn greeted() -> Self {
		Self::new([0; 32], false, true)
	}

	fn new(seed: [u8; 32], client: bool, greeted: bool) -> Self {
		Self {
			core: api::Transport::new(seed, client, greeted),
			media: Media::default(),
		}
	}

	pub(crate) fn error(&self, fault: api::Fault) -> Error {
		Error::fault(fault, self.core.source())
	}

	#[inline]
	pub(crate) fn payload(&mut self) -> Result<Bytes, Error> {
		let (bytes, prefix) = self.core.payload().map_err(|fault| self.error(fault))?;
		// With spare capacity Bytes::from would allocate a reference count.
		if bytes.len() != bytes.capacity() {
			return Err(Error::OutOfMemory);
		}
		let mut data = Bytes::from(bytes);
		data.advance(prefix);
		Ok(data)
	}

	/// Whether [`read`](Self::read) takes more input: the last was polled until nothing
	/// remained, the replies to it were sent, and the connection goes on.
	pub fn wants_read(&self) -> bool {
		self.core.readable()
	}

	/// Takes bytes read from the peer, in order and in pieces of any size, for the next poll to
	/// decode.
	///
	/// Fails with [`Error::Unpolled`], [`Error::Unsent`], or [`Error::Ended`] without taking
	/// any of them when [`wants_read`](Self::wants_read) is false, and with
	/// [`Error::Limit`] when more than 64 MiB would wait to be decoded, which a read of up to
	/// 32 MiB never reaches. [`Error::OutOfMemory`] means the buffer could not grow
	/// or the client could not allocate its opening handshake. Neither case consumes
	/// any of the supplied input. A failed opening also leaves `wants_read()` false and
	/// surfaces on the first client poll.
	///
	/// Polling the bytes can also fail with [`Error::Limit`] when the
	/// protocol replies they trigger exceed 256 KiB before they are sent to the peer.
	pub fn read(&mut self, bytes: &[u8]) -> Result<(), Error> {
		self.core.read(bytes).map_err(|fault| self.error(fault))
	}

	/// Queued wire bytes including headers, capped at `usize::MAX`.
	/// Use this to limit how far media can get ahead of a slow peer.
	/// A caller-supplied `Bytes` slice can retain a larger allocation.
	pub fn outgoing_len(&self) -> usize {
		usize::try_from(self.core.outgoing().queued()).unwrap_or(usize::MAX)
	}

	/// Fill `dst` with the next nonempty wire slices and return how many were filled.
	/// An empty destination or queue returns zero. Only the returned prefix is valid.
	///
	/// Pass the prefix to `write_vectored` and report the byte count with [`sent`](Self::sent).
	/// Dropping the view leaves the same bytes queued, including after a cancelled write.
	/// Each media chunk uses two slices. Choose the batch size to suit the
	/// writer's vector limit and the number of chunks to send per call.
	pub fn outgoing_slices<'a>(&'a self, dst: &mut [IoSlice<'a>]) -> usize {
		let dst_len = dst.len();
		let mut slots = dst.iter_mut();
		let mut offset = self.core.outgoing().offset();
		'packets: for index in 0..dst_len {
			let Some(packet) = self.core.outgoing().packet(index) else {
				break;
			};
			let start = std::mem::take(&mut offset);
			let (headers, data) = match packet {
				api::PayloadRef::Reply(bytes) => {
					let Some(slot) = slots.next() else { break };
					*slot = IoSlice::new(&bytes[start..]);
					continue;
				}
				api::PayloadRef::Media(slot, headers) => (headers, self.media.get(slot)),
			};

			let chunks = if start == 0 {
				let Some(header) = slots.next() else { break };
				*header = IoSlice::new(headers.first());
				if data.is_empty() {
					continue;
				}
				let (chunk, rest) = data.split_at(data.len().min(headers.size()));
				let Some(payload) = slots.next() else { break };
				*payload = IoSlice::new(chunk);
				if rest.is_empty() {
					continue;
				}
				rest.chunks(headers.size())
			} else {
				// Only the first chunk can resume partway through a header or payload.
				let place = headers.locate(start);
				let mut chunks = data[place.data..].chunks(headers.size());
				let mut skip = place.skip;
				if place.header {
					let Some(slot) = slots.next() else { break };
					let header = if place.data == 0 {
						headers.first()
					} else {
						headers.continuation()
					};
					*slot = IoSlice::new(&header[skip..]);
					skip = 0;
				}
				if let Some(first) = chunks.next() {
					let Some(slot) = slots.next() else { break };
					*slot = IoSlice::new(&first[skip..]);
				}
				chunks
			};
			let continuation = IoSlice::new(headers.continuation());
			for chunk in chunks {
				let Some(slot) = slots.next() else { break 'packets };
				*slot = continuation;
				let Some(slot) = slots.next() else { break 'packets };
				*slot = IoSlice::new(chunk);
			}
		}
		let remaining = slots.len();
		dst.len() - remaining
	}

	/// Drop exactly the first `count` bytes sent, even partway through a header or payload.
	///
	/// # Panics
	///
	/// When `count` exceeds [`outgoing_len`](Self::outgoing_len).
	pub fn sent(&mut self, count: usize) {
		let mut remaining = count;
		while remaining != 0 {
			let (used, slot) = self.core.advance(remaining).expect("sent more bytes than queued");
			if let Some(slot) = slot {
				self.media.release(slot);
			}
			remaining -= used;
		}
	}

	/// Stops reading and queueing, keeping what is already queued.
	pub(crate) fn end(&mut self) {
		self.core.end();
	}

	/// Panics if the connection holds more of the peer's input than its limits allow.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self) {
		let (greeting, bytes, capacity) = self.core.buffered();
		assert!(greeting < 1536);
		assert!(bytes <= capacity);
		assert!(capacity <= 64 * 1024 * 1024);
		self.core.input().assert_bounded();
		assert!(self.core.outgoing().replies().1 <= MAX_REPLY_BYTES);
		assert!(self.core.outgoing().replies().0 <= self.core.outgoing().queued());
		let mut total = 0;
		let mut live = 0;
		for index in 0.. {
			let Some(packet) = self.core.outgoing().packet(index) else {
				break;
			};
			let len = match packet {
				api::PayloadRef::Reply(bytes) => bytes.len(),
				api::PayloadRef::Media(slot, headers) => {
					live += 1;
					let data = self.media.get(slot);
					let chunks = data.len().saturating_sub(1) / headers.size();
					let len = headers.first().len() + data.len() + chunks * headers.continuation().len();
					assert_eq!(len, headers.wire_len());
					len
				}
			};
			assert!(len > if index == 0 { self.core.outgoing().offset() } else { 0 });
			total += len as u64;
		}
		assert_eq!(
			self.core.outgoing().queued() + self.core.outgoing().offset() as u64,
			total
		);
		assert_eq!(
			live,
			usize::from(self.media.first.is_some())
				+ self.media.slots.iter().filter(|s| matches!(s, Slot::Live(_))).count()
		);
	}

	#[cfg(test)]
	fn queue_reply(&mut self, packet: Vec<u8>) -> Result<(), Error> {
		self.core.reply(packet).map_err(Error::blocked)
	}

	/// No shared byte handle changes hands until the packet is in the queue.
	pub(crate) fn send(
		&mut self,
		frame: api::Frame,
		data: Bytes,
		timestamp: RtmpTimestamp,
		stream: Option<u32>,
	) -> Result<(), Error> {
		let slot = self.media.reserve()?;
		self.core
			.media(slot, timestamp.value, frame, stream, data.len())
			.map_err(Error::blocked)?;
		self.media.insert(data);
		Ok(())
	}
}

#[cfg(test)]
mod flow;
#[cfg(test)]
mod test;
