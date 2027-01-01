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
	access::{CoreRejectReason, RejectReason},
	api,
	connection::{Config, Connection, Received, Transmit},
	options::{Encryption, KeySize, StreamId},
	packet::*,
	protocol::pending_connection::{
		handshake,
		listen::{AccessControlWait, Listen, ListenPacketOutcome, induction_response},
	},
	rng::Rng,
	settings::ConnInitSettings,
};

use session::{Address, Caller, Held, Tally};

/// How long a SYN cookie stays valid: the bucket it was minted in and the next one.
#[cfg(any(test, feature = "fuzz"))]
const COOKIE_BUCKET: Duration = Duration::from_secs(60);

/// The callers one address can hold memory for, which [`api::Callers`] has places for, each a live
/// session or the retired caller of one that ended: a caller and the restart that follows it. A
/// conclusion that would need more waits for a session to end and its caller's cookies to expire, at
/// most two cookie buckets.
const CALLERS_PER_ADDRESS: usize = 2;

/// The refused callers a listener remembers: as many as one IPv4 address can hold at once, at
/// every port it can send from.
const REFUSALS: usize = u16::MAX as usize * CALLERS_PER_ADDRESS;

/// The callers a listener holds for the application's answer unless told otherwise: Linux's default
/// `somaxconn`, the most connections a TCP listener queues for `accept`.
const MAX_WAITING: usize = 4_096;

/// The accepted callers a listener remembers unless told otherwise: as many as one IPv4 address can
/// open, one from each port.
const MAX_ACCEPTED: usize = u16::MAX as usize;

/// The answers a [`Listener`] holds for [`Listener::poll_transmit`]: one for each datagram a single
/// `recvmmsg` returns, at most Linux's `UIO_MAXIOV`. A driver that takes them after each batch never
/// fills it.
#[cfg(test)]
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
/// The listener refuses callers past either [`set_max_waiting`](Self::set_max_waiting) or
/// [`set_max_accepted`](Self::set_max_accepted). Lowering a limit leaves existing callers in place.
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
	/// The callers in `callers` that count toward `max_waiting` and `max_accepted`.
	tally: Tally,
	/// How many already held when the limits changed may still exceed them.
	#[cfg(any(test, feature = "fuzz"))]
	previous: Tally,
	max_waiting: usize,
	max_accepted: usize,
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
	/// that does not match, or [`Resource`](CoreRejectReason::Resource) if the listener already
	/// remembers as many as [`Listener::set_max_accepted`] allows.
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
			socket_id: rng.socket(),
			cookie_key: Zeroizing::new(rng.random()),
			rng,
			callers: Default::default(),
			deadlines: Default::default(),
			refused: Default::default(),
			max_refused: REFUSALS,
			tally: Tally::default(),
			#[cfg(any(test, feature = "fuzz"))]
			previous: Tally::default(),
			max_waiting: MAX_WAITING,
			max_accepted: MAX_ACCEPTED,
			next_generation: 0,
			stats: Default::default(),
			replies: Default::default(),
			now,
		}
	}

	/// Hold at most `max` callers waiting for [`accept`](Self::accept), [`reject`](Self::reject), or
	/// [`ignore`](Self::ignore), and refuse any past them with [`CoreRejectReason::Backlog`]. Those
	/// already waiting stay. Defaults to 4,096.
	///
	/// A caller that is dropped without an answer keeps its place until its idle timeout.
	pub fn set_max_waiting(&mut self, max: usize) {
		#[cfg(any(test, feature = "fuzz"))]
		{
			self.previous.waiting = self.tally.waiting;
		}
		self.max_waiting = max;
	}

	/// Remember at most `max` accepted callers, and refuse any past them with
	/// [`CoreRejectReason::Resource`]. Those already accepted stay. Defaults to 65,535.
	///
	/// A caller counts while its connection is open, and after it ends until its cookie expires,
	/// within two minutes of its handshake: forgetting it sooner would let a copy of that handshake
	/// open the connection again under the same keys. Allow for both.
	pub fn set_max_accepted(&mut self, max: usize) {
		#[cfg(any(test, feature = "fuzz"))]
		{
			self.previous.accepted = self.tally.accepted;
		}
		self.max_accepted = max;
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
		if let Some((generation, stage)) = self.hear(remote, &packet, now) {
			match stage {
				api::Stage::Waiting | api::Stage::Retired => {}
				api::Stage::Refused => {
					let address = self.callers.get(&remote);
					if let Some(refusal) = address.and_then(|address| address.refusal(generation)) {
						self.refuse(refusal.clone(), remote, local);
					}
				}
				api::Stage::Open => {
					let id = ConnectionId { remote, generation };
					self.stats.delegated_packets += 1;
					let packet = Ok(packet);
					return Some(ListenerEvent::Connection(id, Received { remote, local, packet }));
				}
			}
			return None;
		}

		// Outside a session, only a handshake means anything: an induction is answered
		// without keeping state, and a conclusion opens a session if it echoes a cookie.
		let dest_sockid = packet.dest_sockid();
		let Ok((timestamp, shake)) = handshake(packet) else {
			return self.unsolicited();
		};
		match shake.shake_type {
			ShakeType::Induction
				if dest_sockid == SocketId(0) && shake.info == api::HandshakeVsInfo::V4(api::SocketType::Datagram) =>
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
		let (listen, seen) = self.waiting(id, now).ok_or(AcceptError::Expired)?;
		let answer = if self.tally.accepted < self.max_accepted {
			listen.accept(encryption)
		} else {
			let reason = CoreRejectReason::Resource.into();
			Err((Box::new(listen.reject(reason)), reason))
		};
		match answer {
			Ok(mut opened) => {
				self.change(id.remote, |address| address.answer(id.generation, None));
				opened.settings.peer_last_seen = seen;
				self.stats.cx_opened += 1;
				Ok((id, Connection::opened(now, local, opened)))
			}
			Err((refusal, reason)) => {
				self.change(id.remote, |address| {
					address.answer(id.generation, Some((*refusal).clone()))
				});
				self.remember_refusal(id, now);
				self.refuse(*refusal, id.remote, local);
				Err(AcceptError::Refused(reason))
			}
		}
	}

	/// Refuse `incoming` for `reason`, which the caller is told, again if it repeats its handshake.
	pub fn reject(&mut self, incoming: Incoming, reason: RejectReason) {
		let Incoming { id, local, .. } = incoming;
		let Some((listen, _)) = self.waiting(id, self.now) else {
			return;
		};
		let refusal = listen.reject(reason);
		self.change(id.remote, |address| {
			address.answer(id.generation, Some(refusal.clone()))
		});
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
		// All idle and cookie deadlines expire by the end of the clock.
		// Drain every address without trying to arm a later deadline.
		if now.as_elapsed() == Duration::MAX {
			self.callers.clear();
			self.deadlines.clear();
			self.refused.clear();
			self.tally = Tally::default();
			#[cfg(any(test, feature = "fuzz"))]
			{
				self.previous = Tally::default();
			}
			return;
		}
		while let Some(&(wake, from)) = self.deadlines.first()
			&& wake <= now
		{
			// Moves its deadline past `now`, or removes it with the last caller.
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
		let room = api::queues(self.replies.len());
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
		if self.callers.get(&from).is_some_and(|address| !address.admits(caller)) {
			return self.unsolicited();
		}
		let cookie = shake.syn_cookie;
		let cookie_expiry = Instant::from_nanos(api::cookie_expiry(self.start_time.nanos(), minted));

		let local_sockid = self.rng.socket();
		let listen = Listen::concluding(self.settings.clone(), local_sockid, self.rng.fork(), from, cookie);
		let id = ConnectionId {
			remote: from,
			generation: self.next_generation,
		};
		// Every session is one the application is asked about, or a caller already refused.
		let (held, answer) = match listen.handle_packet(now, conclusion) {
			ListenPacketOutcome::RequestAccess(listen, stream_id) => {
				// Nothing is kept of a caller there is no room for, so one that concludes again is
				// only considered again.
				if let Some(reason) = self.full() {
					self.refuse(listen.reject(reason.into()), from, local);
					return None;
				}
				let key_size = listen.key_size();
				let incoming = Incoming {
					id,
					local,
					stream_id,
					key_size,
				};
				(Held::Waiting(listen), Ok(incoming))
			}
			ListenPacketOutcome::Reject(refusal) => (Held::Refused(Box::new(refusal.clone())), Err(refusal)),
			ListenPacketOutcome::NotHandled(_) => return self.unsolicited(),
		};
		self.next_generation = self
			.next_generation
			.checked_add(1)
			.expect("session generations exhausted");

		let idle = self.settings.peer_idle_timeout;
		let caller = api::Caller {
			generation: id.generation,
			socket: caller.0.0,
			sequence: caller.1.as_raw(),
			cookie,
			local: local_sockid.0,
			stage: match held {
				Held::Waiting(_) => api::Stage::Waiting,
				Held::Refused(_) => api::Stage::Refused,
			},
			accepted: false,
			arrived: now.nanos(),
			seen: now.nanos(),
			until: cookie_expiry.nanos(),
		};
		let address = self.callers.entry(from).or_insert_with(|| Address::new(idle));
		self.deadlines.remove(&(address.wake(), from));
		self.tally.waiting += usize::from(matches!(held, Held::Waiting(_)));
		address.add(now, caller, held);
		self.deadlines.insert((address.wake(), from));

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

	/// Why the listener has no room to ask about another caller, if it has none.
	fn full(&self) -> Option<CoreRejectReason> {
		if self.tally.accepted >= self.max_accepted {
			Some(CoreRejectReason::Resource)
		} else if self.tally.waiting >= self.max_waiting {
			Some(CoreRejectReason::Backlog)
		} else {
			None
		}
	}

	/// The handshake of session `id`, if it still waits for an answer, which the caller gives its
	/// address, and when its peer was last heard.
	fn waiting(&mut self, id: ConnectionId, now: Instant) -> Option<(Listen<AccessControlWait>, Instant)> {
		self.expire(id.remote, now);
		self.callers.get_mut(&id.remote)?.waiting(id.generation)
	}

	/// When the listener next checks on a caller it remembers.
	fn next_deadline(&self) -> Option<Instant> {
		self.deadlines.first().map(|(wake, _)| *wake)
	}

	/// The cookie bucket `now` falls in.
	fn bucket(&self, now: Instant) -> u64 {
		api::bucket(self.start_time.nanos(), now.nanos())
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

	/// The generation and stage of the live caller at `from` that `packet` belongs to, and shows is there: a conclusion's, the
	/// one that opened its session with that cookie, and any other packet's but an induction's, the one
	/// it is addressed to.
	fn hear(&mut self, from: SocketAddr, packet: &Packet, now: Instant) -> Option<(u64, api::Stage)> {
		let source = match packet.control().map(|control| &control.control_type) {
			Some(ControlTypes::Handshake(hs)) if hs.shake_type == ShakeType::Induction => return None,
			Some(ControlTypes::Handshake(hs)) if hs.shake_type == ShakeType::Conclusion => {
				api::Source::Handshake(hs.socket_id.0, hs.init_seq_num.as_raw(), hs.syn_cookie)
			}
			_ => api::Source::Socket(packet.dest_sockid().0),
		};
		self.callers.get_mut(&from)?.hear(now, source)
	}

	/// End `from`'s sessions whose peers have been silent for the idle timeout, and forget its
	/// retired callers whose cookies have expired.
	fn expire(&mut self, from: SocketAddr, now: Instant) {
		self.change(from, |address| address.expire(now));
	}

	/// End `from`'s session `id`.
	fn forget(&mut self, id: ConnectionId, now: Instant) {
		self.change(id.remote, |address| address.end(now, id.generation));
	}

	/// Remember that `id`'s caller was refused, forgetting the oldest refusal past the limit. That
	/// turns nobody away: nothing was sent under a refused caller's keys, so one that concludes
	/// again is only asked about again.
	fn remember_refusal(&mut self, id: ConnectionId, now: Instant) {
		self.refused.push_back(id);
		if self.refused.len() > self.max_refused
			&& let Some(oldest) = self.refused.pop_front()
		{
			self.change(oldest.remote, |address| address.evict(now, oldest.generation));
		}
	}

	/// Change `from`'s callers, and bring the tally and its deadline in line, removing the address with
	/// its last caller.
	fn change(&mut self, from: SocketAddr, change: impl FnOnce(&mut Address)) {
		let Some(address) = self.callers.get_mut(&from) else {
			return;
		};
		let (before, counted) = (address.wake(), address.tally());
		change(address);
		let counts = address.tally();
		self.tally.waiting = self.tally.waiting - counted.waiting + counts.waiting;
		self.tally.accepted = self.tally.accepted - counted.accepted + counts.accepted;
		// A place kept across a limit decrease can't be filled again as callers leave.
		#[cfg(any(test, feature = "fuzz"))]
		{
			self.previous.waiting = self.previous.waiting.min(self.tally.waiting);
			self.previous.accepted = self.previous.accepted.min(self.tally.accepted);
		}
		if address.is_empty() {
			self.deadlines.remove(&(before, from));
			self.callers.remove(&from);
		} else if address.wake() != before {
			self.deadlines.remove(&(before, from));
			self.deadlines.insert((address.wake(), from));
		}
	}

	/// Panics if the listener, just after a timer, keeps a session whose peer has been silent for
	/// its idle timeout, or remembers an ended caller whose cookies have expired, or one past the
	/// expiry of any cookie it could replay, or a caller twice, or more callers at an address
	/// than [`CALLERS_PER_ADDRESS`], or a refused caller that isn't one of the last
	/// `max_refused`, or more waiting or accepted callers than their limits, unless those were
	/// lowered since. Those bound this memory however many conclude, from however many addresses.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self) {
		let now = self.now;
		self.assert_armed();
		assert!(self.refused.len() <= self.max_refused, "remembers too many refusals");
		let everyone = || self.callers.values().flat_map(|address| address.all());
		let tally = Tally {
			waiting: everyone().filter(|c| c.stage == api::Stage::Waiting).count(),
			accepted: everyone().filter(|c| c.accepted).count(),
		};
		assert_eq!(self.tally, tally, "miscounts its callers");
		assert!(
			tally.waiting <= self.max_waiting.max(self.previous.waiting),
			"holds too many waiting callers"
		);
		assert!(
			tally.accepted <= self.max_accepted.max(self.previous.accepted),
			"remembers too many accepted callers"
		);
		let refused: std::collections::HashSet<_> = self.refused.iter().collect();
		for (from, address) in &self.callers {
			address.assert_held();
			let callers: Vec<_> = address.all().collect();
			assert!(
				(1..=CALLERS_PER_ADDRESS).contains(&callers.len()),
				"{from} remembers {} callers",
				callers.len()
			);
			for (i, caller) in callers.iter().enumerate() {
				let name = |caller: &api::Caller| (caller.socket, caller.sequence);
				assert!(
					callers[..i].iter().all(|earlier| name(earlier) != name(caller)),
					"{from} remembers {caller:?} twice"
				);
				let id = ConnectionId {
					remote: *from,
					generation: caller.generation,
				};
				assert!(
					caller.stage != api::Stage::Refused || refused.contains(&id),
					"{from}'s refusal is never forgotten"
				);
				let until = Instant::from_nanos(caller.until);
				assert!(
					match caller.stage {
						api::Stage::Waiting | api::Stage::Refused => !caller.accepted,
						api::Stage::Open => caller.accepted,
						api::Stage::Retired => caller.accepted || refused.contains(&id),
					},
					"{from} remembers {caller:?} toward no limit"
				);
				if let Some(since) = session::since(caller) {
					assert!(
						Instant::from_nanos(caller.seen) <= now
							&& now < since.saturating_add(self.settings.peer_idle_timeout),
						"{from}'s session outlived its idle timeout: {caller:?}"
					);
				} else {
					assert!(now < until, "a retired caller outlived its cookies at {until:?}");
				}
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
				self.deadlines.contains(&(address.wake(), *from)),
				"{from} has no deadline at {:?}",
				address.wake()
			);
			for caller in address.all() {
				let deadline = match session::since(&caller) {
					Some(since) => since.saturating_add(self.settings.peer_idle_timeout),
					None => Instant::from_nanos(caller.until),
				};
				assert!(
					address.wake() <= deadline,
					"{from} is checked at {:?}, after {deadline:?}",
					address.wake()
				);
			}
		}
	}
}

#[cfg(test)]
mod model;
#[cfg(test)]
mod test;
