use crate::Error;
use crate::chunk_io::Packet;
use crate::handshake::{Handshake, HandshakeError, HandshakeInProgress, HandshakeStep, PeerType};
use crate::messages::{MessagePayload, RtmpMessage};
use crate::sessions::CodecError;
use crate::sessions::connection::{CommonControl, Connection};
use crate::time::RtmpTimestamp;
use bytes::{Buf, BytesMut};
use std::time::Duration;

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
	/// `read` took bytes that no poll has exhausted yet.
	unpolled: bool,
	/// Nothing more is read or queued. What is already queued can still be sent.
	ended: bool,
}

enum Handshaking {
	Initial(Handshake),
	InProgress(HandshakeInProgress),
}

impl Io {
	/// The server's side of a new connection.
	pub(crate) fn server(seed: [u8; 32]) -> Self {
		let handshake = Handshake::from_seed(PeerType::Server, seed);
		Self::new(Handshaking::Initial(handshake))
	}

	/// The client's side of a new connection, which opens the handshake.
	pub(crate) fn client(seed: [u8; 32]) -> Self {
		let (handshake, opening) = Handshake::from_seed(PeerType::Client, seed).generate_outbound_p0_and_p1();
		let mut io = Self::new(Handshaking::InProgress(HandshakeInProgress::WaitingForP0(handshake)));
		io.queue(&opening);
		io
	}

	fn new(handshake: Handshaking) -> Self {
		Self {
			handshake: Some(handshake),
			greeting: Vec::new(),
			connection: Connection::default(),
			outgoing: BytesMut::new(),
			replies: 0,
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
	/// any of them when [`wants_read`](Self::wants_read) is false.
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
				self.queue(&response_bytes);
				self.handshake = Some(Handshaking::InProgress(handshake));
				self.unpolled = false;
				Ok(false)
			}
			HandshakeStep::Completed {
				response_bytes,
				remaining_bytes,
			} => {
				self.queue(&response_bytes);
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
		let message = self.connection.deserializer.get_next_message(&[]);
		let message = message.map_err(CodecError::from)?;
		if message.is_none() && self.unpolled {
			self.unpolled = false;
			if let Some(ack) = self.connection.acknowledge(RtmpTimestamp::from_elapsed(now))? {
				self.queue(&ack.bytes);
			}
		}
		Ok(message)
	}

	/// Applies a control message, queueing any answer, or returns the message it otherwise is.
	/// Fails on AMF0, which [`MessagePayload::amf0`] reads.
	pub(crate) fn control(
		&mut self,
		payload: &MessagePayload,
		timestamp: RtmpTimestamp,
	) -> Result<Option<RtmpMessage>, Error> {
		let message = payload.to_rtmp_message().map_err(CodecError::from)?;
		match self.connection.handle_common(message, timestamp)? {
			CommonControl::Unhandled(message) => return Ok(Some(message)),
			CommonControl::Handled(Some(answer)) => self.queue_reply(&answer)?,
			CommonControl::Handled(None)
			| CommonControl::Acknowledgement { .. }
			| CommonControl::PingResponse { .. } => {}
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
		let packet = self.connection.send(message, timestamp, stream_id, false, false)?;
		self.queue_reply(&packet)
	}

	/// Queues a reply or another packet the connection's progress depends on.
	pub(crate) fn queue_reply(&mut self, packet: &Packet) -> Result<(), Error> {
		if self.ended {
			return Err(Error::Ended);
		}
		self.queue(&packet.bytes);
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
		}
	}

	fn receive(&mut self, bytes: &[u8]) -> Result<(), Error> {
		self.connection.bytes_received += bytes.len() as u64;
		Ok(self.connection.deserializer.push(bytes).map_err(CodecError::from)?)
	}
}
