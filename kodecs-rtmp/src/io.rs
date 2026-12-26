use crate::Error;
use crate::connection::Connection;
use crate::handshake::{Handshake, HandshakeError, HandshakeInProgress, HandshakeStep};
use crate::messages::{MessagePayload, RtmpMessage};
use crate::time::RtmpTimestamp;
use bytes::{Buf, Bytes, BytesMut};
use std::time::Duration;

/// The maximum number of protocol-reply bytes that may wait to be sent.
pub(crate) const MAX_REPLY_BYTES: usize = 256 * 1024;

/// A connection's bytes in both directions, the handshake included.
///
/// Every state of a connection carries it and hands it to the next, so a message read halfway
/// and bytes not yet written survive the change. After each socket event:
///
/// 1. Write [`outgoing`](Self::outgoing) to the socket and report how much went with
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
	outgoing: BytesMut,
	/// How many leading bytes of `outgoing` run through its last reply: everything but the
	/// media a role queued since. `read` waits for them, so replies cannot pile up.
	replies: usize,
	/// Protocol-reply bytes queued since the last drain. Media queued by a role is not included.
	pending_reply_bytes: usize,
	/// `read` took bytes that no poll has exhausted yet.
	unpolled: bool,
	/// Nothing more is read or queued. What is already queued can still be sent.
	ended: bool,
}

/// The body of an FLV tag.
pub(crate) enum Media {
	Audio(Bytes),
	Video(Bytes),
}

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
		let mut io = Self::new(Some(Handshaking::InProgress(HandshakeInProgress::WaitingForP0(
			handshake,
		))));
		io.queue(&opening);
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
			outgoing: BytesMut::new(),
			replies: 0,
			pending_reply_bytes: 0,
			unpolled: false,
			ended: false,
		}
	}

	/// Whether [`read`](Self::read) takes more input: the last was polled until nothing
	/// remained, the replies to it were sent, and the connection goes on.
	pub fn wants_read(&self) -> bool {
		self.readable().is_ok()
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
		self.readable()?;
		if bytes.is_empty() {
			return Ok(());
		}
		if self.handshake.is_some() {
			self.greeting.extend_from_slice(bytes);
		} else {
			self.receive(bytes)?;
		}
		self.unpolled = true;
		Ok(())
	}

	/// The bytes to write to the peer next, empty when there are none.
	pub fn outgoing(&self) -> &[u8] {
		&self.outgoing
	}

	/// Drops the first `count` bytes of [`outgoing`](Self::outgoing), which the peer was sent.
	///
	/// # Panics
	///
	/// When `count` exceeds the length of [`outgoing`](Self::outgoing).
	pub fn sent(&mut self, count: usize) {
		self.outgoing.advance(count);
		self.replies = self.replies.saturating_sub(count);
		if self.replies == 0 {
			self.pending_reply_bytes = 0;
		}
	}

	fn readable(&self) -> Result<(), Error> {
		match self {
			Self { ended: true, .. } => Err(Error::Ended),
			Self { unpolled: true, .. } => Err(Error::Unpolled),
			Self { replies: 1.., .. } => Err(Error::Unsent),
			_ => Ok(()),
		}
	}

	/// Stops reading and queueing, keeping what is already queued.
	pub(crate) fn end(&mut self) {
		self.ended = true;
	}

	/// Panics if the connection holds more of the peer's input than its limits allow.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self) {
		if let Some(Handshaking::InProgress(handshake)) = &self.handshake {
			handshake.assert_bounded();
		}
		self.connection.deserializer.assert_bounded();
		assert!(self.pending_reply_bytes <= MAX_REPLY_BYTES);
	}

	/// Advances the handshake with what was read, returning whether it has completed.
	pub(crate) fn poll_handshake(&mut self) -> Result<bool, Error> {
		if self.ended {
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
		.map_err(|HandshakeError::BadVersionId| Error::Version)?;
		match step {
			HandshakeStep::InProgress {
				handshake,
				response_bytes,
			} => {
				self.queue_reply(&response_bytes)?;
				self.handshake = Some(Handshaking::InProgress(handshake));
				self.unpolled = false;
				Ok(false)
			}
			HandshakeStep::Completed {
				response_bytes,
				remaining_bytes,
			} => {
				self.queue_reply(&response_bytes)?;
				self.receive(&remaining_bytes)?;
				Ok(true)
			}
		}
	}

	/// The next whole message after the handshake. `None` once what was read is exhausted,
	/// which acknowledges it if the peer's window is due.
	pub(crate) fn next(&mut self, now: Duration) -> Result<Option<MessagePayload>, Error> {
		if self.ended {
			return Err(Error::Ended);
		}
		let message = self.connection.deserializer.get_next_message(&[])?;
		if message.is_none() && self.unpolled {
			self.unpolled = false;
			if let Some(ack) = self.connection.acknowledge(RtmpTimestamp::from_elapsed(now))? {
				self.queue_reply(&ack)?;
			}
		}
		Ok(message)
	}

	/// Returns the media `payload` holds, or applies any other message to the connection, queueing
	/// its answer. Fails on AMF0, which [`MessagePayload::command`] reads.
	pub(crate) fn media(&mut self, payload: &MessagePayload, timestamp: RtmpTimestamp) -> Result<Option<Media>, Error> {
		match payload.to_rtmp_message()? {
			RtmpMessage::AudioData { data } => return Ok(Some(Media::Audio(data))),
			RtmpMessage::VideoData { data } => return Ok(Some(Media::Video(data))),
			message => {
				if let Some(answer) = self.connection.control(message, timestamp)? {
					self.queue_reply(&answer)?;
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
		self.queue_reply(&packet)
	}

	/// Queues a reply or another packet the connection's progress depends on.
	pub(crate) fn queue_reply(&mut self, packet: &[u8]) -> Result<(), Error> {
		if self.ended {
			return Err(Error::Ended);
		}
		if self.pending_reply_bytes.saturating_add(packet.len()) > MAX_REPLY_BYTES {
			return Err(Error::Limit(crate::error::Limit::PendingReplies));
		}
		self.queue(packet);
		Ok(())
	}

	/// Queues media, which does not hold back reading.
	pub(crate) fn send(&mut self, message: &MessagePayload) -> Result<(), Error> {
		if self.ended {
			return Err(Error::Ended);
		}
		Ok(self.connection.serializer.serialize_into(&mut self.outgoing, message)?)
	}

	fn queue(&mut self, reply: &[u8]) {
		// An empty handshake response must not turn media queued before it into a reply.
		if !reply.is_empty() {
			self.outgoing.extend_from_slice(reply);
			self.replies = self.outgoing.len();
			self.pending_reply_bytes += reply.len();
		}
	}

	fn receive(&mut self, bytes: &[u8]) -> Result<(), Error> {
		self.connection.deserializer.push(bytes)?;
		self.connection.bytes_received += bytes.len() as u64;
		Ok(())
	}
}
