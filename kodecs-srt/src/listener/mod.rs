mod session;
mod statistics;

pub use statistics::ListenerStatistics;

use std::{
	collections::{BTreeSet, HashMap, VecDeque},
	net::{IpAddr, SocketAddr},
	time::Duration,
};

use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;
use zeroize::Zeroizing;

use crate::{
	Instant,
	access::RejectReason,
	connection::{Config, Connection, Received, Transmit},
	options::{Encryption, KeySize, StreamId},
	packet::*,
	protocol::pending_connection::listen::{AccessControlWait, Listen, ListenPacketOutcome, induction_response},
	rng::Rng,
	settings::ConnInitSettings,
};

use session::{Address, Caller, Session, Slot, State};

/// How long a SYN cookie stays valid: the bucket it was minted in and the next one.
const COOKIE_BUCKET: Duration = Duration::from_secs(60);

/// The callers one address can hold memory for, each a live session or the retired caller of
/// one that ended: a caller and the restart that follows it. A conclusion that would need more
/// waits for a session to end and its caller's cookies to expire, at most two cookie buckets.
const CALLERS_PER_ADDRESS: usize = 2;

/// The refused callers a listener remembers: as many as one IPv4 address can hold at once, at
/// every port it can send from.
const REFUSALS: usize = u16::MAX as usize * CALLERS_PER_ADDRESS;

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
/// let mut listener = Listener::new(now(), &Config::default(), rand::random());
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
	start_time: Instant,
	settings: ConnInitSettings,
	/// The socket id induction responses carry.
	socket_id: SocketId,
	/// Draws each session's socket id and keys.
	rng: Rng,
	/// The HMAC key SYN cookies are minted with, random per listener.
	cookie_key: Zeroizing<[u8; 20]>,
	/// The callers at each address holding any.
	callers: HashMap<SocketAddr, Address>,
	/// Each address in `callers` once, at its [`Address::wake`].
	deadlines: BTreeSet<(Instant, SocketAddr)>,
	/// The last sessions refused, oldest first, whether or not `callers` still remembers them:
	/// it remembers no refused caller but these.
	refused: VecDeque<ConnectionId>,
	/// The most `refused` holds: [`REFUSALS`], but in tests.
	max_refused: usize,
	next_generation: u64,
	stats: ListenerStatistics,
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
pub struct ConnectionId {
	remote: SocketAddr,
	/// Which of the listener's sessions it is, counting from the first.
	generation: u64,
}

/// A caller waiting for [`Listener::accept`], [`Listener::reject`], or [`Listener::ignore`].
///
/// The listener hands out one for each caller, however often it repeats its handshake. It expires an
/// [idle timeout](Config::with_idle_timeout) later, held or dropped, and a caller still asking then
/// gets a new one.
#[derive(Debug)]
#[must_use = "the caller waits until it is accepted, rejected, or ignored"]
pub struct Incoming {
	id: ConnectionId,
	/// The local address its handshake reached.
	local: Option<IpAddr>,
	stream_id: Option<StreamId>,
	key_size: Option<KeySize>,
}

impl Incoming {
	/// The caller's address, which it proved it receives at.
	pub fn remote(&self) -> SocketAddr {
		self.id.remote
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
	/// A listener whose connections all use `config`.
	///
	/// For every call, supply 32 fresh bytes from a cryptographically secure random number
	/// generator (e.g. `rand::random()`). The `seed` determines the listener's cookie key and
	/// each session's identifiers and key material. Reusing a seed with encryption can repeat
	/// the AES-CTR keystream.
	pub fn new(now: Instant, config: &Config, seed: [u8; 32]) -> Self {
		let mut rng = Rng::from_seed(seed);
		Self {
			start_time: now,
			settings: config.settings(None),
			socket_id: rng.random(),
			cookie_key: Zeroizing::new(rng.random()),
			rng,
			callers: Default::default(),
			deadlines: Default::default(),
			refused: Default::default(),
			max_refused: REFUSALS,
			next_generation: 0,
			stats: Default::default(),
			replies: Default::default(),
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
				// At debug, since anyone can send garbage and would otherwise fill the log.
				tracing::debug!(%remote, %error, "ignored a malformed datagram");
				self.stats.rx_parse_errors += 1;
				return None;
			}
		};
		self.stats.rx_packets += 1;
		self.expire(remote, now);
		if let Some(session) = self.route(remote, &packet) {
			session.last_seen = now;
			match &session.state {
				State::Waiting(_) => {}
				State::Refused(refusal) => {
					let refusal = refusal.as_ref().clone();
					self.refuse(refusal, remote, local);
				}
				State::Open => {
					let id = session.id;
					self.stats.delegated_packets += 1;
					let packet = Ok(packet);
					return Some(ListenerEvent::Connection(id, Received { remote, local, packet }));
				}
			}
			return None;
		}

		// Outside a session, only a handshake means anything: an induction is answered
		// without keeping state, and a conclusion opens a session if it echoes a cookie.
		let Packet::Control(ControlPacket {
			timestamp,
			dest_sockid,
			control_type: ControlTypes::Handshake(shake),
		}) = packet
		else {
			return self.unsolicited();
		};
		match shake.shake_type {
			ShakeType::Induction
				if dest_sockid == SocketId(0) && shake.info == HandshakeVsInfo::V4(SocketType::Datagram) =>
			{
				let caller = (shake.socket_id, shake.init_seq_num);
				let cookie = self.cookie(remote, self.bucket(now), caller);
				let packet = induction_response(&self.settings, self.socket_id, timestamp, shake, cookie);
				if self.reply(Reply { packet, remote, local }) {
					self.stats.tx_packets += 1;
				}
				None
			}
			ShakeType::Conclusion => {
				let conclusion = ControlPacket {
					timestamp,
					dest_sockid,
					control_type: ControlTypes::Handshake(shake.clone()),
				};
				self.conclude(now, conclusion.into(), &shake, remote, local)
			}
			_ => self.unsolicited(),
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
		let (session, listen) = self.waiting(id, now).ok_or(AcceptError::Expired)?;
		match listen.accept(encryption) {
			Ok(mut opened) => {
				opened.settings.peer_last_seen = session.last_seen;
				self.stats.cx_opened += 1;
				Ok((id, Connection::opened(now, local, opened)))
			}
			Err((refusal, reason)) => {
				session.state = State::Refused(refusal.clone());
				self.remember_refusal(id, now);
				self.refuse(*refusal, id.remote, local);
				Err(AcceptError::Refused(reason))
			}
		}
	}

	/// Refuse `incoming` for `reason`, which the caller is told, again if it repeats its handshake.
	pub fn reject(&mut self, incoming: Incoming, reason: RejectReason) {
		let Incoming { id, local, .. } = incoming;
		let Some((session, listen)) = self.waiting(id, self.now) else {
			return;
		};
		let refusal = listen.reject(reason);
		session.state = State::Refused(Box::new(refusal.clone()));
		self.remember_refusal(id, self.now);
		self.refuse(refusal, id.remote, local);
	}

	/// Forget `incoming` without an answer, such as when too many wait. Its next handshake asks again.
	pub fn ignore(&mut self, incoming: Incoming) {
		self.forget(incoming.id, self.now);
	}

	/// Forget a connection that is over. Later packets for it are dropped, and counted in
	/// [`rx_unsolicited`](ListenerStatistics::rx_unsolicited).
	pub fn remove(&mut self, id: ConnectionId) {
		self.stats.cx_dropped += 1;
		self.forget(id, self.now);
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
		while self.next_deadline().is_some_and(|wake| wake <= now)
			&& let Some((_, from)) = self.deadlines.pop_first()
		{
			// Arms the address again, past `now`, if it still holds a caller.
			self.expire(from, now);
		}
	}

	/// When to call [`handle_timeout`](Self::handle_timeout) if nothing happens sooner, or `None` while
	/// no caller is remembered. It is due at once while a datagram waits to be sent.
	#[must_use]
	pub fn poll_timeout(&self) -> Option<Instant> {
		if !self.replies.is_empty() {
			return Some(self.now);
		}
		// A caller heard from since its deadline was set wakes the driver once at the old one, which
		// moves it.
		self.next_deadline().map(|at| at.max(self.now))
	}

	/// The counters so far.
	///
	/// They count the listener's own answers. A connection it accepted counts as
	/// [opened](ListenerStatistics::cx_opened) and never as
	/// [rejected](ListenerStatistics::cx_rejected), even if it is [aborted](Connection::abort) before
	/// its response leaves, which refuses the caller.
	pub fn stats(&self) -> ListenerStatistics {
		self.stats.clone()
	}

	fn advance(&mut self, now: Instant) -> Instant {
		self.now = self.now.max(now);
		self.now
	}

	/// Count a packet that reached no session and can't start one.
	fn unsolicited(&mut self) -> Option<ListenerEvent> {
		self.stats.rx_unsolicited += 1;
		None
	}

	/// Queue `reply`, unless too many wait. Returns whether it did.
	fn reply(&mut self, reply: Reply) -> bool {
		let room = self.replies.len() < REPLIES;
		if room {
			self.replies.push_back(reply);
		}
		room
	}

	fn refuse(&mut self, packet: Packet, remote: SocketAddr, local: Option<IpAddr>) {
		if self.reply(Reply { packet, remote, local }) {
			self.stats.cx_rejected += 1;
		}
	}

	/// Open a session for the caller at `from` that sent `conclusion`, carrying `shake`, if it echoes a
	/// cookie, and ask about it unless it wants what this crate can't serve.
	fn conclude(
		&mut self,
		now: Instant,
		conclusion: Packet,
		shake: &HandshakeControlInfo,
		from: SocketAddr,
		local: Option<IpAddr>,
	) -> Option<ListenerEvent> {
		let caller = (shake.socket_id, shake.init_seq_num);
		let bucket = self.bucket(now);
		let Some(minted) = [bucket, bucket.saturating_sub(1)]
			.into_iter()
			.find(|bucket| self.cookie(from, *bucket, caller) == shake.syn_cookie)
		else {
			return self.unsolicited();
		};
		// A caller this address already holds, concluding again under another cookie or
		// once its session ended, is a copy of a handshake already answered. Admit a new
		// one only if it fits beside them. Forgetting a retired caller early instead would
		// let a late copy of its conclusion open its session again under the same keys, so
		// a caller restarting again from the same port waits for the oldest cookie to expire.
		let slots = self.callers.get(&from).map_or(&[][..], |address| &address.slots);
		if slots.iter().any(|slot| slot.caller() == caller) || slots.len() >= CALLERS_PER_ADDRESS {
			return self.unsolicited();
		}
		let cookie = shake.syn_cookie;
		let cookie_expiry = self
			.start_time
			.saturating_add(COOKIE_BUCKET.saturating_mul(u32::try_from(minted.saturating_add(2)).unwrap_or(u32::MAX)));

		let local_sockid = self.rng.random();
		let listen = Listen::concluding(self.settings.clone(), local_sockid, self.rng.fork(), from, cookie);
		let id = ConnectionId {
			remote: from,
			generation: self.next_generation,
		};
		// Every session is one the application is asked about, or a caller already refused.
		let (state, answer) = match listen.handle_packet(now, conclusion) {
			ListenPacketOutcome::RequestAccess(listen, stream_id) => {
				let key_size = listen.key_size();
				let incoming = Incoming {
					id,
					local,
					stream_id,
					key_size,
				};
				(State::Waiting(listen), Ok(incoming))
			}
			ListenPacketOutcome::Reject(refusal) => (State::Refused(Box::new(refusal.clone())), Err(refusal)),
			ListenPacketOutcome::NotHandled(_) => return self.unsolicited(),
		};
		self.next_generation = self
			.next_generation
			.checked_add(1)
			.expect("session generations exhausted");

		let idle = self.settings.peer_idle_timeout;
		let slot = Slot::Live(Box::new(Session {
			local_sockid,
			caller,
			cookie,
			cookie_expiry,
			id,
			state,
			last_seen: now,
		}));
		let address = self.callers.entry(from).or_insert_with(|| {
			let wake = slot.deadline(idle);
			self.deadlines.insert((wake, from));
			Address {
				slots: Vec::with_capacity(CALLERS_PER_ADDRESS),
				wake,
			}
		});
		address.slots.push(slot);
		address.arm(from, now, idle, &mut self.deadlines);

		match answer {
			Ok(incoming) => {
				self.stats.cx_inbound += 1;
				Some(ListenerEvent::Incoming(incoming))
			}
			Err(refusal) => {
				self.remember_refusal(id, now);
				self.refuse(refusal, from, local);
				None
			}
		}
	}

	/// The session `id` and its handshake, if it still waits for an answer, which the caller gives it.
	fn waiting(&mut self, id: ConnectionId, now: Instant) -> Option<(&mut Session, Listen<AccessControlWait>)> {
		self.expire(id.remote, now);
		let slots = &mut self.callers.get_mut(&id.remote)?.slots;
		let session = slots.iter_mut().find_map(|slot| match slot {
			Slot::Live(session) if session.id == id => Some(&mut **session),
			_ => None,
		})?;
		match std::mem::replace(&mut session.state, State::Open) {
			State::Waiting(listen) => Some((session, *listen)),
			state => {
				session.state = state;
				None
			}
		}
	}

	/// When the listener next checks on a caller it remembers.
	fn next_deadline(&self) -> Option<Instant> {
		self.deadlines.first().map(|(wake, _)| *wake)
	}

	/// The cookie bucket `now` falls in.
	fn bucket(&self, now: Instant) -> u64 {
		now.saturating_duration_since(self.start_time).as_secs() / COOKIE_BUCKET.as_secs()
	}

	/// The SYN cookie for the handshake identity `caller` at `from` in `bucket`, which only this
	/// listener can mint. A duplicate induction gets the same cookie within a bucket.
	fn cookie(&self, from: SocketAddr, bucket: u64, caller: Caller) -> i32 {
		let mut mac = Hmac::<Sha1>::new_from_slice(&*self.cookie_key).expect("HMAC takes any key length");
		let ip = match from.ip() {
			std::net::IpAddr::V4(ip) => ip.to_ipv6_mapped(),
			std::net::IpAddr::V6(ip) => ip,
		};
		mac.update(&ip.octets());
		mac.update(&from.port().to_be_bytes());
		mac.update(&bucket.to_be_bytes());
		mac.update(&caller.0.0.to_be_bytes());
		mac.update(&caller.1.as_raw().to_be_bytes());
		// The handshake's field keeps 32 bits of the MAC.
		let tag = mac.finalize().into_bytes();
		i32::from_be_bytes([tag[0], tag[1], tag[2], tag[3]])
	}

	/// The session at `from` that `packet` belongs to: a conclusion's, the one its caller opened
	/// with that cookie, and any other packet's but an induction's, the one it is addressed to.
	fn route(&mut self, from: SocketAddr, packet: &Packet) -> Option<&mut Session> {
		let handshake = packet.control().and_then(|control| match &control.control_type {
			ControlTypes::Handshake(hs) => Some(hs),
			_ => None,
		});
		if handshake.is_some_and(|hs| hs.shake_type == ShakeType::Induction) {
			return None;
		}
		let conclusion = handshake.filter(|hs| hs.shake_type == ShakeType::Conclusion);
		let belongs = |session: &Session| match conclusion {
			Some(hs) => (hs.socket_id, hs.init_seq_num) == session.caller && hs.syn_cookie == session.cookie,
			None => packet.dest_sockid() == session.local_sockid,
		};
		self.callers
			.get_mut(&from)?
			.slots
			.iter_mut()
			.find_map(|slot| match slot {
				Slot::Live(session) if belongs(session) => Some(&mut **session),
				_ => None,
			})
	}

	/// End `from`'s sessions whose peers have been silent for the idle timeout, and forget its
	/// retired callers whose cookies have expired.
	fn expire(&mut self, from: SocketAddr, now: Instant) {
		let idle = self.settings.peer_idle_timeout;
		self.retain(from, now, |slot| now < slot.deadline(idle) || slot.end(now));
	}

	/// End `from`'s session `id`.
	fn forget(&mut self, id: ConnectionId, now: Instant) {
		self.retain(id.remote, now, |slot| {
			slot.generation() != id.generation || slot.end(now)
		});
	}

	/// Remember that `id`'s caller was refused, forgetting the oldest refusal past the limit. That
	/// turns nobody away: nothing was sent under a refused caller's keys, so one that concludes
	/// again is only asked about again.
	fn remember_refusal(&mut self, id: ConnectionId, now: Instant) {
		self.refused.push_back(id);
		if self.refused.len() > self.max_refused
			&& let Some(oldest) = self.refused.pop_front()
		{
			self.retain(oldest.remote, now, |slot| slot.generation() != oldest.generation);
		}
	}

	/// Keep each of `from`'s callers that `keep` does.
	fn retain(&mut self, from: SocketAddr, now: Instant, keep: impl FnMut(&mut Slot) -> bool) {
		let Some(address) = self.callers.get_mut(&from) else {
			return;
		};
		address.slots.retain_mut(keep);
		address.arm(from, now, self.settings.peer_idle_timeout, &mut self.deadlines);
		if address.slots.is_empty() {
			self.callers.remove(&from);
		}
	}

	/// Panics if the listener, just after a timer, keeps a session whose peer has been silent for
	/// its idle timeout, or remembers an ended caller whose cookies have expired, or one past the
	/// expiry of any cookie it could replay, or a caller twice, or more callers at an address
	/// than [`CALLERS_PER_ADDRESS`], or a refused caller that isn't one of the last
	/// `max_refused`. Those bound this memory by the callers the driver accepts or leaves
	/// waiting, however many conclude.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self) {
		let now = self.now;
		self.assert_armed();
		assert!(self.refused.len() <= self.max_refused, "remembers too many refusals");
		let refused: std::collections::HashSet<_> = self.refused.iter().collect();
		for (from, Address { slots, .. }) in &self.callers {
			assert!(
				(1..=CALLERS_PER_ADDRESS).contains(&slots.len()),
				"{from} remembers {} callers",
				slots.len()
			);
			for (i, slot) in slots.iter().enumerate() {
				assert!(
					slots[..i].iter().all(|earlier| earlier.caller() != slot.caller()),
					"{from} remembers {:?} twice",
					slot.caller()
				);
				let until = match slot {
					Slot::Live(session) => {
						assert!(
							!matches!(session.state, State::Refused(_)) || refused.contains(&session.id),
							"{from}'s refusal is never forgotten"
						);
						assert!(
							session.last_seen <= now && now < slot.deadline(self.settings.peer_idle_timeout),
							"{from}'s session outlived its idle timeout, last seen at {:?}",
							session.last_seen
						);
						session.cookie_expiry
					}
					Slot::Retired { until, .. } => {
						assert!(now < *until, "a retired caller outlived its cookies at {until:?}");
						*until
					}
				};
				assert!(
					until <= now.saturating_add(2 * COOKIE_BUCKET),
					"{from}'s caller is kept until {until:?}, past {now:?}'s cookies"
				);
			}
		}
	}

	/// Panics unless every remembered address has exactly one deadline, no later than any of its
	/// callers', and no other address has one.
	#[cfg(any(test, feature = "fuzz"))]
	fn assert_armed(&self) {
		assert_eq!(
			self.deadlines.len(),
			self.callers.len(),
			"a deadline for each address held"
		);
		for (from, address) in &self.callers {
			assert!(
				self.deadlines.contains(&(address.wake, *from)),
				"{from} has no deadline at {:?}",
				address.wake
			);
			for slot in &address.slots {
				let deadline = slot.deadline(self.settings.peer_idle_timeout);
				assert!(
					address.wake <= deadline,
					"{from} is checked at {:?}, after {deadline:?}",
					address.wake
				);
			}
		}
	}
}

#[cfg(test)]
mod model;
#[cfg(test)]
mod test;
