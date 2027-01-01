use crate::chunk_io::ChunkDeserializer;
use crate::messages::MessagePayload;
use crate::time::RtmpTimestamp;
use crate::{Error, api};
use bytes::Bytes;
use std::collections::VecDeque;
use std::io::IoSlice;
use std::time::Duration;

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
	/// `None` once the handshake completed.
	handshake: Option<api::Handshake>,
	/// Handshake bytes `read` took since the last poll.
	greeting: Vec<u8>,
	deserializer: ChunkDeserializer,
	link: api::Link,
	outgoing: VecDeque<Packet>,
	cursor: api::Cursor,
}

impl Error {
	fn blocked(block: api::Blocked) -> Self {
		match block {
			api::Blocked::Ended => Self::Ended,
			api::Blocked::Unpolled => Self::Unpolled,
			api::Blocked::Unsent => Self::Unsent,
			api::Blocked::Replies => Self::Limit(crate::Limit::PendingReplies),
		}
	}
}

enum Packet {
	Reply(Vec<u8>),
	Media(api::Headers, Bytes),
}

impl Packet {
	fn len(&self) -> usize {
		match self {
			Self::Reply(bytes) => bytes.len(),
			Self::Media(headers, _) => headers.wire_len(),
		}
	}
}

impl Io {
	/// The server's side of a new connection.
	pub(crate) fn server(seed: [u8; 32]) -> Self {
		Self::new(Some(api::Handshake::seeded(seed)))
	}

	/// The client's side of a new connection, which opens the handshake.
	pub(crate) fn client(seed: [u8; 32]) -> Self {
		let mut handshake = api::Handshake::seeded(seed);
		let mut opening = Vec::new();
		handshake.start(&mut opening).expect("room for the handshake's opening");
		let mut io = Self::new(Some(handshake));
		io.queue_reply(opening).expect("the handshake fits an empty queue");
		io
	}

	/// Either side of a connection past its handshake, which would take most of a model check.
	#[cfg(test)]
	pub(crate) fn greeted() -> Self {
		Self::new(None)
	}

	fn new(handshake: Option<api::Handshake>) -> Self {
		Self {
			handshake,
			greeting: Vec::new(),
			deserializer: ChunkDeserializer::new(),
			link: api::Link::new(),
			outgoing: VecDeque::new(),
			cursor: api::Cursor::new(),
		}
	}

	/// Whether [`read`](Self::read) takes more input: the last was polled until nothing
	/// remained, the replies to it were sent, and the connection goes on.
	pub fn wants_read(&self) -> bool {
		self.cursor.readable().is_ok()
	}

	/// Takes bytes read from the peer, in order and in pieces of any size, for the next poll to
	/// decode.
	///
	/// Fails with [`Error::Unpolled`], [`Error::Unsent`], or [`Error::Ended`] without taking
	/// any of them when [`wants_read`](Self::wants_read) is false, and with
	/// [`Error::Limit`] when more than 64 MiB would wait to be decoded, which a read of up to
	/// 32 MiB never reaches. Polling the bytes can also fail with [`Error::Limit`] when the
	/// protocol replies they trigger exceed 256 KiB before they are sent to the peer.
	pub fn read(&mut self, bytes: &[u8]) -> Result<(), Error> {
		self.cursor.readable().map_err(Error::blocked)?;
		if bytes.is_empty() {
			return Ok(());
		}
		if self.handshake.is_some() {
			if !api::input_room(self.greeting.len(), bytes.len()) {
				return Err(Error::Limit(crate::error::Limit::UndecodedInput));
			}
			self.greeting.extend_from_slice(bytes);
		} else {
			self.receive(bytes)?;
		}
		self.cursor.read();
		Ok(())
	}

	/// Queued wire bytes including headers, capped at `usize::MAX`.
	/// Use this to limit how far media can get ahead of a slow peer.
	/// A small `Bytes` slice can retain a much larger allocation. For long
	/// queues, copy small received frames once before sharing them across peers.
	pub fn outgoing_len(&self) -> usize {
		usize::try_from(self.cursor.queued()).unwrap_or(usize::MAX)
	}

	/// Fill `dst` with the next nonempty wire slices and return how many were filled.
	/// An empty destination or queue returns zero. Only the returned prefix is valid.
	///
	/// Pass the prefix to `write_vectored` and report the byte count with [`sent`](Self::sent).
	/// Dropping the view leaves the same bytes queued, including after a cancelled write.
	/// Each media chunk uses two slices. Choose the batch size to suit the
	/// writer's vector limit and the number of chunks to send per call.
	pub fn outgoing_slices<'a>(&'a self, dst: &mut [IoSlice<'a>]) -> usize {
		let mut slots = dst.iter_mut();
		let mut offset = self.cursor.offset();
		'packets: for packet in &self.outgoing {
			let start = std::mem::take(&mut offset);
			let (headers, data) = match packet {
				Packet::Reply(bytes) => {
					let Some(slot) = slots.next() else { break };
					*slot = IoSlice::new(&bytes[start..]);
					continue;
				}
				Packet::Media(headers, data) => (headers, data),
			};

			// Only the first chunk can start partway through a header or payload.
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
		assert!(count <= self.outgoing_len(), "sent more bytes than queued");
		let mut remaining = count;
		while remaining != 0 {
			let (used, spent) = self.cursor.advance(self.outgoing[0].len(), remaining);
			assert!(used != 0, "wire cursor and packet deque disagree");
			if spent {
				self.outgoing.pop_front();
			}
			remaining -= used;
		}
	}

	/// Stops reading and queueing, keeping what is already queued.
	pub(crate) fn end(&mut self) {
		self.cursor.end();
	}

	/// Panics if the connection holds more of the peer's input than its limits allow.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self) {
		if let Some(handshake) = &self.handshake {
			assert!(handshake.remaining().len() < 1536, "a whole packet stayed buffered");
		}
		self.deserializer.assert_bounded();
		assert!(self.cursor.replies().1 <= MAX_REPLY_BYTES);
		assert!(self.cursor.replies().0 <= self.cursor.queued());
		assert_eq!(
			self.cursor.queued() + self.cursor.offset() as u64,
			self.outgoing.iter().map(|p| p.len() as u64).sum::<u64>()
		);
		assert!(
			self.outgoing
				.front()
				.map_or(self.cursor.offset() == 0, |p| self.cursor.offset() < p.len())
		);
	}

	/// Advances the handshake with what was read, returning whether it has completed.
	pub(crate) fn poll_handshake(&mut self) -> Result<bool, Error> {
		if self.cursor.ended() {
			return Err(Error::Ended);
		}
		let Some(handshake) = &mut self.handshake else {
			return Ok(true);
		};
		if self.greeting.is_empty() {
			return Ok(false);
		}
		let mut answer = Vec::new();
		let done = handshake
			.process(&std::mem::take(&mut self.greeting), &mut answer)
			.map_err(|error| match error {
				api::HandshakeError::BadVersion => Error::Version,
				api::HandshakeError::OutOfMemory => Error::OutOfMemory,
				api::HandshakeError::Finished => unreachable!("completion and errors end the handshake"),
			})?;
		self.queue_reply(answer)?;
		if done {
			let handshake = self.handshake.take().expect("the handshake just completed");
			self.receive(handshake.remaining())?;
		} else {
			self.cursor.exhausted();
		}
		Ok(done)
	}

	/// The next whole message after the handshake. `None` once what was read is exhausted,
	/// which acknowledges it if the peer's window is due.
	pub(crate) fn next(&mut self, now: Duration) -> Result<Option<MessagePayload>, Error> {
		if self.cursor.ended() {
			return Err(Error::Ended);
		}
		let message = self.deserializer.get_next_message(&[])?;
		if message.is_none() && self.cursor.exhausted() {
			self.respond(|link, _| link.acknowledge(RtmpTimestamp::from_elapsed(now).value))?;
		}
		Ok(message)
	}

	/// Queues what `write` answers the peer with, all of it or nothing.
	pub(crate) fn respond<T>(
		&mut self,
		write: impl FnOnce(&mut api::Link, &mut api::Assembler) -> Result<T, api::Fault>,
	) -> Result<T, Error> {
		self.answer(&[], write)
	}

	/// Queues the answer to the message that holds `data`, which a failure to read it cites.
	pub(crate) fn answer<T>(
		&mut self,
		data: &[u8],
		write: impl FnOnce(&mut api::Link, &mut api::Assembler) -> Result<T, api::Fault>,
	) -> Result<T, Error> {
		self.reserve()?;
		let result = write(&mut self.link, &mut self.deserializer.assembler);
		let reply = self.link.take();
		let result = result.map_err(|fault| Error::fault(fault, data))?;
		if let Some(reply) = reply {
			self.queue_reply(reply)?;
		}
		Ok(result)
	}

	/// Makes room for a packet before changing the wire cursor or header history.
	fn reserve(&mut self) -> Result<(), Error> {
		if self.outgoing.len() == self.outgoing.capacity() {
			self.outgoing.try_reserve(1).map_err(|_| Error::OutOfMemory)?;
		}
		Ok(())
	}

	/// Queues a reply or another packet the connection's progress depends on.
	pub(crate) fn queue_reply(&mut self, packet: Vec<u8>) -> Result<(), Error> {
		if packet.is_empty() {
			return Ok(());
		}
		self.reserve()?;
		self.cursor.queue(packet.len(), true).map_err(Error::blocked)?;
		self.outgoing.push_back(Packet::Reply(packet));
		Ok(())
	}

	/// Queues media, which does not hold back reading.
	pub(crate) fn send(&mut self, message: MessagePayload) -> Result<(), Error> {
		if self.cursor.ended() {
			return Err(Error::Ended);
		}
		self.reserve()?;
		let size = message.data.len();
		let headers = self
			.link
			.media(
				message.timestamp.value,
				message.type_id,
				message.message_stream_id,
				size,
			)
			.ok_or(Error::MessageTooLong { size })?;
		self.cursor.queue(headers.wire_len(), false).map_err(Error::blocked)?;
		self.outgoing.push_back(Packet::Media(headers, message.data));
		Ok(())
	}

	fn receive(&mut self, bytes: &[u8]) -> Result<(), Error> {
		self.deserializer.push(bytes)?;
		self.link.receive(bytes.len() as u32);
		Ok(())
	}
}

#[cfg(test)]
mod flow;
#[cfg(test)]
mod test;
