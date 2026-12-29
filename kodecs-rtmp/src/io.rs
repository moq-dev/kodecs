use crate::chunk_io::Headers;
use crate::connection::Connection;
use crate::handshake::{Handshake, HandshakeError, HandshakeInProgress, HandshakeStep};
use crate::messages::{MessagePayload, RtmpMessage};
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
	handshake: Option<Handshaking>,
	/// Handshake bytes `read` took since the last poll.
	greeting: Vec<u8>,
	pub(crate) connection: Connection,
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
	Media(Headers, Bytes),
}

impl Packet {
	fn len(&self) -> usize {
		match self {
			Self::Reply(bytes) => bytes.len(),
			Self::Media(headers, _) => headers.wire_len,
		}
	}

	fn slice(&self, offset: usize) -> &[u8] {
		match self {
			Self::Reply(bytes) => &bytes[offset..],
			Self::Media(headers, data) => headers.slice(data, offset),
		}
	}
}

/// The body of an FLV tag.
pub(crate) enum Media {
	Audio(Bytes),
	Video(Bytes),
}

#[expect(
	clippy::large_enum_variant,
	reason = "the I/O state machine keeps one handshake state at a time"
)]
enum Handshaking {
	Initial(Handshake),
	InProgress(HandshakeInProgress),
}

impl Io {
	/// The server's side of a new connection.
	pub(crate) fn server(seed: [u8; 32]) -> Self {
		let handshake = Handshake::from_seed(seed);
		Self::new(Some(Handshaking::Initial(handshake)))
	}

	/// The client's side of a new connection, which opens the handshake.
	pub(crate) fn client(seed: [u8; 32]) -> Self {
		let (handshake, opening) = Handshake::from_seed(seed).generate_outbound_p0_and_p1();
		let mut io = Self::new(Some(Handshaking::InProgress(handshake)));
		io.queue_reply(opening).expect("the handshake fits an empty queue");
		io
	}

	/// Either side of a connection past its handshake, which would take most of a model check.
	#[cfg(test)]
	pub(crate) fn greeted() -> Self {
		Self::new(None)
	}

	fn new(handshake: Option<Handshaking>) -> Self {
		Self {
			handshake,
			greeting: Vec::new(),
			connection: Connection::default(),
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
		let mut filled = 0;
		let mut offset = self.cursor.offset();
		for packet in &self.outgoing {
			while offset < packet.len() {
				let Some(slot) = dst.get_mut(filled) else { return filled };
				let bytes = packet.slice(offset);
				*slot = IoSlice::new(bytes);
				offset += bytes.len();
				filled += 1;
			}
			offset = 0;
		}
		filled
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
		if let Some(Handshaking::InProgress(handshake)) = &self.handshake {
			handshake.assert_bounded();
		}
		self.connection.deserializer.assert_bounded();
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
		let Some(handshake) = self.handshake.take() else {
			return Ok(true);
		};
		if self.greeting.is_empty() {
			self.handshake = Some(handshake);
			return Ok(false);
		}
		let greeting = std::mem::take(&mut self.greeting);
		let step = match handshake {
			Handshaking::Initial(handshake) => handshake.process_bytes(&greeting),
			Handshaking::InProgress(handshake) => handshake.process_bytes(&greeting),
		}
		.map_err(|error| match error {
			HandshakeError::BadVersionId => Error::Version,
			HandshakeError::OutOfMemory => Error::OutOfMemory,
		})?;
		match step {
			HandshakeStep::InProgress {
				handshake,
				response_bytes,
			} => {
				self.queue_reply(response_bytes)?;
				self.handshake = Some(Handshaking::InProgress(handshake));
				self.cursor.exhausted();
				Ok(false)
			}
			HandshakeStep::Completed {
				response_bytes,
				remaining_bytes,
			} => {
				self.queue_reply(response_bytes)?;
				self.receive(&remaining_bytes)?;
				Ok(true)
			}
		}
	}

	/// The next whole message after the handshake. `None` once what was read is exhausted,
	/// which acknowledges it if the peer's window is due.
	pub(crate) fn next(&mut self, now: Duration) -> Result<Option<MessagePayload>, Error> {
		if self.cursor.ended() {
			return Err(Error::Ended);
		}
		let message = self.connection.deserializer.get_next_message(&[])?;
		if message.is_none()
			&& self.cursor.exhausted()
			&& let Some(ack) = self.connection.acknowledge(RtmpTimestamp::from_elapsed(now))?
		{
			self.queue_reply(ack)?;
		}
		Ok(message)
	}

	/// Returns the media `payload` holds, or applies any other message to the connection, queueing
	/// its answer. Fails on AMF0, which [`MessagePayload::command`] reads.
	pub(crate) fn media(&mut self, payload: &MessagePayload, timestamp: RtmpTimestamp) -> Result<Option<Media>, Error> {
		match payload.body()? {
			api::Body::Audio => return Ok(Some(Media::Audio(payload.data.clone()))),
			api::Body::Video => return Ok(Some(Media::Video(payload.data.clone()))),
			api::Body::Unknown => {}
			api::Body::Control(message) => {
				if let Some(answer) = self.connection.control(message, timestamp)? {
					self.queue_reply(answer)?;
				}
			}
		}
		Ok(None)
	}

	/// Queues a message the peer waits for.
	pub(crate) fn reply(
		&mut self,
		message: RtmpMessage,
		timestamp: RtmpTimestamp,
		stream_id: u32,
	) -> Result<(), Error> {
		let packet = self.connection.send(message, timestamp, stream_id, false)?;
		self.queue_reply(packet)
	}

	/// Queues a reply or another packet the connection's progress depends on.
	pub(crate) fn queue_reply(&mut self, packet: Vec<u8>) -> Result<(), Error> {
		self.cursor.queue(packet.len(), true).map_err(Error::blocked)?;
		if !packet.is_empty() {
			self.outgoing.push_back(Packet::Reply(packet));
		}
		Ok(())
	}

	/// Queues media, which does not hold back reading.
	pub(crate) fn send(&mut self, message: MessagePayload) -> Result<(), Error> {
		if self.cursor.ended() {
			return Err(Error::Ended);
		}
		let headers = self.connection.serializer.headers(&message, false)?;
		self.cursor.queue(headers.wire_len, false).map_err(Error::blocked)?;
		self.outgoing.push_back(Packet::Media(headers, message.data));
		Ok(())
	}

	fn receive(&mut self, bytes: &[u8]) -> Result<(), Error> {
		self.connection.deserializer.push(bytes)?;
		self.connection.flow.receive(bytes.len() as u32);
		Ok(())
	}
}

#[cfg(test)]
mod test;
