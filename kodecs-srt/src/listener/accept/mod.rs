use std::net::IpAddr;

use super::*;
use crate::{
	Encryption,
	access::RejectReason,
	conn::{Config, Connection, Received, Transmit},
	options::{KeySize, StreamId},
};

/// The answers a [`Listener`] holds for [`Listener::poll_transmit`]: one for each datagram a single
/// `recvmmsg` returns, at most Linux's `UIO_MAXIOV`. A driver that takes them after each batch never
/// fills it.
const REPLIES: usize = 1_024;

/// Answers the callers of one socket, and hands out a [`Connection`] for each one accepted.
///
/// It touches no socket or clock. Give every datagram to [`handle`](Self::handle), which returns a
/// caller to answer or a packet for a connection already open. After every call that takes input,
/// send what [`poll_transmit`](Self::poll_transmit) returns until `None`. Then wait for a datagram or
/// for [`poll_timeout`](Self::poll_timeout), which goes to [`handle_timeout`](Self::handle_timeout).
///
/// ```no_run
/// # fn serve() -> Result<(), Box<dyn std::error::Error>> {
/// use std::{collections::HashMap, net::UdpSocket, time::Duration};
///
/// use kodecs_srt::{Config, Event, Instant, Listener, ListenerEvent, Received};
///
/// let socket = UdpSocket::bind("0.0.0.0:9000")?;
/// let start = std::time::Instant::now();
/// let now = || Instant::from_elapsed(start.elapsed());
/// let mut listener = Listener::new(now(), &Config::default(), &mut rand::rng());
/// let mut conns = HashMap::new();
/// let (mut outgoing, mut incoming) = (Vec::new(), [0; 1500]);
/// loop {
///     while let Some(transmit) = listener.poll_transmit(&mut outgoing) {
///         let _ = socket.send_to(&outgoing, transmit.remote);
///     }
///     let mut wake = listener.poll_timeout();
///     conns.retain(|id, conn: &mut kodecs_srt::Connection| {
///         conn.handle_timeout(now());
///         while let Some(transmit) = conn.poll_transmit(now(), u64::MAX, 1, &mut outgoing) {
///             let _ = socket.send_to(&outgoing, transmit.remote);
///         }
///         while let Some((_sent, payload)) = conn.poll_recv(now()) {
///             println!("{} bytes", payload.len());
///         }
///         while let Some(event) = conn.poll_event() {
///             if let Event::Closed(_) = event {
///                 listener.remove(*id);
///                 return false;
///             }
///         }
///         wake = wake.into_iter().chain(conn.poll_timeout()).min();
///         true
///     });
///
///     let wait = wake.map(|at| at.max(now()) - now());
///     socket.set_read_timeout(wait.map(|wait| wait.max(Duration::from_micros(1))))?;
///     if let Ok((length, remote)) = socket.recv_from(&mut incoming) {
///         match listener.handle(now(), Received::new(remote, None, &incoming[..length])) {
///             Some(ListenerEvent::Incoming(caller)) if caller.stream_id() == Some("live") => {
///                 match listener.accept(now(), caller, None) {
///                     Ok((id, conn)) => _ = conns.insert(id, conn),
///                     // One caller's mistake, such as asking for encryption: serve the rest.
///                     Err(error) => eprintln!("{error}"),
///                 }
///             }
///             Some(ListenerEvent::Incoming(caller)) => {
///                 listener.reject(caller, kodecs_srt::access::ServerRejectReason::Forbidden.into());
///             }
///             Some(ListenerEvent::Connection(id, received)) => {
///                 if let Some(conn) = conns.get_mut(&id) {
///                     conn.handle(now(), received);
///                 }
///             }
///             _ => {}
///         }
///     }
///     listener.handle_timeout(now());
/// }
/// # }
/// ```
///
/// A caller costs memory only once it proves it receives at its address, by echoing a cookie: while it
/// waits for an answer, while its connection hears from it, and until that cookie expires, within two
/// minutes.
/// An address holds at most two callers, so one that restarts gets a second connection, and the
/// first closes on its idle timeout.
///
/// Each call takes the time since the fixed origin of an [`Instant`], one origin for the listener and
/// its connections. A clock that steps back stands still instead.
#[derive(Debug)]
pub struct Listener {
	pub(crate) inner: MultiplexListener,
	replies: VecDeque<Reply>,
	/// The latest time any call gave.
	now: Instant,
}

/// The answer to a handshake, until it is sent.
#[derive(Debug)]
struct Reply {
	packet: Packet,
	remote: SocketAddr,
	local: Option<IpAddr>,
}

/// Who a datagram [`Listener::handle`] took is for.
#[derive(Debug)]
#[non_exhaustive]
pub enum ListenerEvent {
	/// A new caller waits for an answer.
	Incoming(Incoming),
	/// Pass the datagram to this connection's [`Connection::handle`].
	Connection(ConnectionId, Received),
}

/// A connection a [`Listener`] accepted.
///
/// Its address alone does not identify it, since a caller can restart from the same one.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ConnectionId(pub(super) SessionId);

/// A caller waiting for [`Listener::accept`], [`Listener::reject`], or [`Listener::ignore`].
///
/// The listener hands out one for each caller, however often it repeats its handshake. It expires an
/// [idle timeout](Config::with_idle_timeout) later, held or dropped, and a caller still asking then
/// gets a new one.
#[derive(Debug)]
#[must_use = "the caller waits until it is accepted, rejected, or ignored"]
pub struct Incoming {
	pub(super) id: SessionId,
	/// The local address its handshake reached.
	local: Option<IpAddr>,
	stream_id: Option<StreamId>,
	key_size: Option<KeySize>,
}

impl Incoming {
	/// The caller's address, which it proved it receives at.
	pub fn remote(&self) -> SocketAddr {
		self.id.0
	}

	/// What the caller asks for, if it says, which can parse as an
	/// [`AccessControlList`](crate::access::AccessControlList).
	pub fn stream_id(&self) -> Option<&str> {
		self.stream_id.as_deref().map(String::as_str)
	}

	/// The size of the keys the caller sent, or `None` if it asks for plaintext. Only
	/// [`Listener::accept`] checks that they open with the passphrase.
	pub fn key_size(&self) -> Option<KeySize> {
		self.key_size
	}
}

/// Why [`Listener::accept`] opened no connection.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum AcceptError {
	/// The caller waited longer than the idle timeout. If it still asks, it gets a new [`Incoming`].
	#[error("the caller waited too long to be accepted")]
	Expired,
	/// The caller asked for what the listener can't give it, and was refused: usually encryption
	/// that does not match.
	#[error("the caller was refused: {0}")]
	Refused(RejectReason),
}

impl Listener {
	/// A listener whose connections all use `config`. `rng` seeds their identifiers and keys, and the
	/// cookies callers echo.
	pub fn new(now: Instant, config: &Config, rng: &mut (impl CryptoRng + ?Sized)) -> Self {
		Self {
			inner: MultiplexListener::with_address(now, None, config.settings(None), rng),
			replies: VecDeque::new(),
			now,
		}
	}

	/// Take a datagram from the socket, and return who it is for. `None` means the listener
	/// answered it or dropped it, counted in [`stats`](Self::stats).
	#[must_use]
	pub fn handle(&mut self, now: Instant, received: Received) -> Option<ListenerEvent> {
		let now = self.advance(now);
		let Received { remote, local, packet } = received;
		let packet = match packet {
			Ok(packet) => packet,
			Err(error) => {
				self.inner.handle_packet_receive_error(now, error.into());
				return None;
			}
		};
		match self.inner.handle_packet(now, (packet, remote)) {
			Action::RequestAccess(id, request) => {
				self.inner.stats.cx_inbound += 1;
				let key_size = self.inner.session(id, now).and_then(|session| match &session.state {
					SessionState::AccessControlWait(listen) => listen.key_size(),
					_ => None,
				});
				Some(ListenerEvent::Incoming(Incoming {
					id,
					local,
					stream_id: request.stream_id,
					key_size,
				}))
			}
			Action::DelegatePacket(id, (packet, _)) => {
				self.inner.stats.delegated_packets += 1;
				let packet = Ok(packet);
				let received = Received { remote, local, packet };
				Some(ListenerEvent::Connection(ConnectionId(id), received))
			}
			action => {
				self.answer(action, local);
				None
			}
		}
	}

	/// Open `incoming`'s connection, under `encryption` or in plaintext.
	///
	/// The connection sends the caller's handshake response before anything else, so route its
	/// [address](Incoming::remote) and [`ConnectionId`] before polling it. [Aborting](Connection::abort)
	/// it before then refuses the caller. Encryption that does not
	/// match the caller's refuses the caller instead.
	///
	/// A passphrase costs about a millisecond here, to derive the key that protects the others.
	pub fn accept(
		&mut self,
		now: Instant,
		incoming: Incoming,
		encryption: Option<Encryption>,
	) -> Result<(ConnectionId, Connection), AcceptError> {
		let now = self.advance(now);
		let Incoming { id, local, .. } = incoming;
		let answer = AccessControlResponse::Accepted(encryption);
		match self.inner.handle_access_control_response(now, id, answer) {
			Action::OpenConnection(_, opened) => {
				self.inner.handle_success(now, ResultOf::OpenConnection(id));
				// The connection sends the response itself.
				let (_, opened) = *opened;
				Ok((ConnectionId(id), Connection::accepted(now, local, opened)))
			}
			Action::RejectConnection(id, reason, packet) => {
				self.answer(Action::RejectConnection(id, reason, packet), local);
				Err(AcceptError::Refused(reason))
			}
			_ => Err(AcceptError::Expired),
		}
	}

	/// Refuse `incoming` for `reason`, which the caller is told, again if it repeats its handshake.
	pub fn reject(&mut self, incoming: Incoming, reason: RejectReason) {
		let Incoming { id, local, .. } = incoming;
		let answer = AccessControlResponse::Rejected(reason);
		let action = self.inner.handle_access_control_response(self.now, id, answer);
		self.answer(action, local);
	}

	/// Forget `incoming` without an answer, such as when too many wait. Its next handshake asks again.
	pub fn ignore(&mut self, incoming: Incoming) {
		self.inner.remove_session(incoming.id, self.now);
	}

	/// Forget a connection that is over. Later packets for it are dropped, and counted in
	/// [`rx_unsolicited`](ListenerStatistics::rx_unsolicited).
	pub fn remove(&mut self, id: ConnectionId) {
		self.inner.handle_success(self.now, ResultOf::DropConnection(id.0));
	}

	/// Replace `buf` with a datagram to send, or return `None` if there are none yet.
	///
	/// Up to 1,024 answers wait here. Any past that is lost, as the network might lose it, and its
	/// caller asks again.
	#[must_use]
	pub fn poll_transmit(&mut self, buf: &mut Vec<u8>) -> Option<Transmit> {
		buf.clear();
		let Reply { packet, remote, local } = self.replies.pop_front()?;
		packet.serialize(buf);
		Some(Transmit {
			remote,
			local,
			segment_size: None,
			retransmitted: 0,
		})
	}

	/// Forget the callers that went silent: call it when [`poll_timeout`](Self::poll_timeout) says, and
	/// as often besides as is convenient.
	pub fn handle_timeout(&mut self, now: Instant) {
		let now = self.advance(now);
		self.inner.expire_due(now);
	}

	/// When to call [`handle_timeout`](Self::handle_timeout) if nothing happens sooner, or `None` while
	/// no caller is remembered. It is due at once while a datagram waits to be sent.
	#[must_use]
	pub fn poll_timeout(&self) -> Option<Instant> {
		if !self.replies.is_empty() {
			return Some(self.now);
		}
		self.inner.next_deadline().map(|at| at.max(self.now))
	}

	/// The counters so far.
	///
	/// They count the listener's own answers. A connection it accepted counts as
	/// [opened](ListenerStatistics::cx_opened) and never as
	/// [rejected](ListenerStatistics::cx_rejected), even if it is [aborted](Connection::abort) before
	/// its response leaves, which refuses the caller.
	pub fn stats(&self) -> ListenerStatistics {
		self.inner.stats.clone()
	}

	fn advance(&mut self, now: Instant) -> Instant {
		self.now = self.now.max(now);
		self.now
	}

	/// Queue the datagram `action` answers a handshake with, if it does.
	fn answer(&mut self, action: Action, local: Option<IpAddr>) {
		let stats = &mut self.inner.stats;
		let ((packet, remote), sent) = match action {
			Action::SendPacket(packet) => (packet, &mut stats.tx_packets),
			Action::RejectConnection(_, _, packet) => (packet, &mut stats.cx_rejected),
			_ => return,
		};
		if self.replies.len() < REPLIES {
			*sent += 1;
			self.replies.push_back(Reply { packet, remote, local });
		}
	}
}

#[cfg(test)]
mod parity;
#[cfg(test)]
mod test;
