//! Runs a [`Connection`] in step with the API it replaces, a [`Connect`] and the
//! [`DuplexConnection`] it opens driven as moq-srt drives them, through generated sessions with
//! a real listener. Given the same inputs at the same times, both send the same datagrams,
//! release the same payloads, count the same statistics, ask to wake at the same instants, and
//! close for the same cause.
//!
//! They differ where the new one refuses what the old one took: media on a connection that is
//! closing or only receives. `test` covers those, and `disconnect`, which the old one lacks.

use std::collections::VecDeque;

use proptest::prelude::*;
use rand::{RngExt, SeedableRng, rngs::StdRng};

use super::{Connection, *};
use crate::{
	access::CoreRejectReason,
	listener::{
		self, AccessControlResponse, MultiplexListener, NextInputContext,
		accept::{Listener, ListenerEvent},
	},
	options::{KeySize, MediaDirection},
	protocol::pending_connection::connect::{ConclusionStep, ConclusionWait, Connect, InductionStep, InductionWait},
	settings::{ConnInitSettings, KeyMaterialRefreshSettings, KeySettings},
};

pub(super) const LISTENER: ([u8; 4], u16) = ([127, 0, 0, 1], 2000);
pub(super) const CALLER: ([u8; 4], u16) = ([127, 0, 0, 1], 2001);
const STRANGER: ([u8; 4], u16) = ([127, 0, 0, 1], 2002);
const RETRY: Duration = Duration::from_millis(100);
const TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
	/// The caller's application sends a burst of payloads this long.
	Send {
		length: usize,
		count: usize,
	},
	/// The listener's application does.
	PeerSend {
		length: usize,
		count: usize,
	},
	/// The caller's application stops or resumes reading.
	Read(bool),
	/// Repairs may cost this many payload bytes a turn.
	Budget(u64),
	/// The network carries nothing, or resumes.
	Cut(bool),
	/// A datagram the listener sent arrives again with a byte changed, from its address or a
	/// stranger's.
	Corrupt {
		index: usize,
		stranger: bool,
	},
	Close,
	PeerClose,
	Abort,
}

#[derive(Clone, Debug)]
struct Session {
	seed: u64,
	/// The direction the caller carries encrypted media in.
	encryption: Option<MediaDirection>,
	/// Whether the listener refuses the call.
	refuse: bool,
	loss: f64,
	delay: Duration,
	latency: Duration,
	idle_timeout: Duration,
	max_datagrams: usize,
	/// Each step and the time since the one before.
	ops: Vec<(Duration, Op)>,
}

fn session() -> impl Strategy<Value = Session> {
	let length = prop_oneof![4 => Just(1316usize), 2 => 0usize..1316, 1 => 1317usize..6000];
	let op = prop_oneof![
		20 => (length.clone(), 1usize..24).prop_map(|(length, count)| Op::Send { length, count }),
		20 => (length, 1usize..24).prop_map(|(length, count)| Op::PeerSend { length, count }),
		2 => any::<bool>().prop_map(Op::Read),
		3 => prop_oneof![Just(0u64), Just(1316), 0u64..6000, Just(u64::MAX)].prop_map(Op::Budget),
		2 => prop_oneof![1 => Just(true), 3 => Just(false)].prop_map(Op::Cut),
		3 => (0usize..1500, any::<bool>()).prop_map(|(index, stranger)| Op::Corrupt { index, stranger }),
		1 => Just(Op::Close),
		1 => Just(Op::PeerClose),
		1 => Just(Op::Abort),
	];
	// Mostly bursts and frame times, and now and then a wait past a deadline.
	let gap = prop_oneof![
		4 => Just(Duration::ZERO),
		4 => (0u64..20_000).prop_map(Duration::from_micros),
		1 => (0u64..1_500).prop_map(Duration::from_millis),
	];
	(
		any::<u64>(),
		proptest::option::of(prop_oneof![Just(MediaDirection::Send), Just(MediaDirection::Receive)]),
		proptest::bool::weighted(0.05),
		prop_oneof![Just(0.0), Just(0.05), Just(0.3)],
		(0u64..60).prop_map(Duration::from_millis),
		(0u64..300).prop_map(Duration::from_millis),
		prop_oneof![Just(5_000u64), 1u64..2_000].prop_map(Duration::from_millis),
		1usize..40,
		proptest::collection::vec((gap, op), 1..150),
	)
		.prop_map(
			|(seed, encryption, refuse, loss, delay, latency, idle_timeout, max_datagrams, ops)| Session {
				seed,
				encryption,
				refuse,
				loss,
				delay,
				latency,
				idle_timeout,
				max_datagrams,
				ops,
			},
		)
}

pub(super) fn serialize(packet: &Packet) -> Vec<u8> {
	let mut bytes = Vec::new();
	packet.serialize(&mut bytes);
	bytes
}

fn keys(direction: MediaDirection) -> KeySettings {
	KeySettings {
		direction,
		key_size: KeySize::AES128,
		passphrase: "a parity passphrase".to_string().try_into().unwrap(),
	}
}

/// The API [`Connection`] replaces, with the retries and timeout its driver adds.
#[expect(clippy::large_enum_variant, reason = "a test")]
enum Old {
	Induction(Connect<InductionWait>),
	Conclusion(Connect<ConclusionWait>),
	Open(DuplexConnection),
	Ended(Reason),
}

struct Dialed {
	old: Old,
	queued: Option<Packet>,
	retry: Instant,
	timeout: Instant,
	aborted: bool,
}

impl Dialed {
	fn handle(&mut self, now: Instant, remote: SocketAddr, datagram: &[u8]) {
		let packet = Packet::parse(&mut &datagram[..], false)
			.map(|packet| (packet, remote))
			.map_err(ReceivePacketError::Parse);
		if !matches!(self.old, Old::Open(_)) && now >= self.timeout {
			return self.end(Reason::Timeout);
		}
		self.old = match std::mem::replace(&mut self.old, Old::Ended(Reason::Local)) {
			Old::Induction(connect) => match connect.handle_packet(packet, now) {
				InductionStep::Concluding(connect, (packet, _)) => {
					self.queued = Some(packet);
					self.retry = now.saturating_add(RETRY);
					Old::Conclusion(connect)
				}
				InductionStep::Pending(connect) | InductionStep::NotHandled(connect, _) => Old::Induction(connect),
				InductionStep::Failure(error) => panic!("{error}"),
			},
			Old::Conclusion(connect) => match connect.handle_packet(packet, now) {
				ConclusionStep::Connected(connection) => {
					self.queued = None;
					Old::Open(DuplexConnection::new(connection))
				}
				ConclusionStep::Pending(connect) | ConclusionStep::NotHandled(connect, _) => Old::Conclusion(connect),
				ConclusionStep::Rejected(reject) => Old::Ended(Reason::Refused(reject.reason())),
				ConclusionStep::Failure(error) => {
					let error = error.into_inner().expect("a reason").to_string();
					// The wording differs, so only the kind of failure is compared.
					Old::Ended(match error.as_str() {
						"listener negotiated a zero flight window" => Reason::Handshake(HandshakeError::FlowWindow),
						"listener did not match the encryption asked for" => {
							Reason::Handshake(HandshakeError::Encryption)
						}
						"peer cannot carry the configured encrypted media direction" => {
							Reason::Handshake(HandshakeError::Direction)
						}
						error if error.starts_with("listener asked for unsupported") => {
							Reason::Handshake(HandshakeError::Unsupported(crate::Unsupported::Filter))
						}
						error => {
							assert!(error.starts_with("listener negotiated a packet size"), "{error}");
							Reason::Handshake(HandshakeError::PacketSize(0))
						}
					})
				}
			},
			Old::Open(mut connection) => {
				connection.handle_packet_input(now, packet);
				Old::Open(connection)
			}
			old => old,
		};
	}

	fn end(&mut self, reason: Reason) {
		if matches!(self.old, Old::Induction(_) | Old::Conclusion(_)) {
			self.old = Old::Ended(reason);
			self.queued = None;
		}
	}

	fn handle_timeout(&mut self, now: Instant) {
		if let Old::Open(connection) = &mut self.old {
			connection.check_timers(now);
			return;
		}
		if now >= self.timeout {
			return self.end(Reason::Timeout);
		}
		if now >= self.retry {
			self.retry = now.saturating_add(RETRY);
			match &self.old {
				Old::Induction(connect) => self.queued = Some(connect.retransmit().0),
				Old::Conclusion(connect) => self.queued = Some(connect.retransmit(now).0),
				_ => {}
			}
		}
	}

	/// The datagrams to send, repairing within `budget` payload bytes.
	fn transmit(&mut self, now: Instant, mut budget: u64) -> Vec<Vec<u8>> {
		let mut packets = Vec::from_iter(self.queued.take());
		if let Old::Open(connection) = &mut self.old {
			while let Some((packet, to)) = connection.next_packet_with(now, |repair| {
				let cost = repair.payload.len() as u64;
				let affords = cost <= budget;
				budget -= if affords { cost } else { 0 };
				affords
			}) {
				assert_eq!(to, LISTENER.into());
				packets.push(packet);
			}
		}
		packets.iter().map(serialize).collect()
	}

	fn reason(&self) -> Option<Reason> {
		match &self.old {
			Old::Induction(_) | Old::Conclusion(_) => None,
			Old::Ended(reason) => Some(*reason),
			Old::Open(connection) if connection.is_open() => None,
			Old::Open(connection) => Some(
				match connection.close_cause().expect("a closed connection has a cause") {
					Close::Shutdown => Reason::Shutdown,
					Close::PeerIdle => Reason::PeerIdle,
					Close::Local => Reason::Local,
					Close::Aborted if self.aborted => Reason::Aborted,
					Close::Aborted => Reason::Protocol,
					Close::Socket => unreachable!("no socket fails"),
				},
			),
		}
	}
}

/// The other end of the session: the listener's, or the caller's that [`calling`](Self::calling) is.
pub(super) struct Peer {
	listener: MultiplexListener,
	/// Where the end under test sends from.
	remote: SocketAddr,
	calling: Option<Connect<ConclusionWait>>,
	refuse: bool,
	pub(super) connection: Option<DuplexConnection>,
	/// Whether it ended its stream, or was refused.
	closed: bool,
}

impl Peer {
	pub(super) fn new(now: Instant, settings: ConnInitSettings, refuse: bool, rng: &mut StdRng) -> Self {
		Self {
			listener: MultiplexListener::new(now, LISTENER.into(), settings, rng),
			remote: CALLER.into(),
			calling: None,
			refuse,
			connection: None,
			closed: false,
		}
	}

	/// A caller waiting for its conclusion's response, and the connection `listener` accepted it with.
	pub(super) fn calling(
		now: Instant,
		settings: ConnInitSettings,
		listener: &mut Listener,
		rng: &mut StdRng,
	) -> (Self, Connection) {
		let connect = Connect::new(LISTENER.into(), CALLER.0.into(), settings.clone(), None, rng);
		let (connect, (induction, _)) = connect.start();
		let receive = |packet| Received::new(CALLER.into(), None, &serialize(&packet)[..]);
		assert!(listener.handle(now, receive(induction)).is_none());
		let mut buf = Vec::new();
		let _ = listener.poll_transmit(&mut buf).expect("an induction is answered");
		let answer = Packet::parse(&mut &buf[..], false).unwrap();
		let InductionStep::Concluding(connect, (conclusion, _)) =
			connect.handle_packet(Ok((answer, LISTENER.into())), now)
		else {
			panic!("the induction concludes");
		};
		let Some(ListenerEvent::Incoming(incoming)) = listener.handle(now, receive(conclusion)) else {
			panic!("the caller asks");
		};
		let (_, connection) = listener.accept(now, incoming, None).unwrap();
		let peer = Self {
			remote: LISTENER.into(),
			calling: Some(connect),
			..Self::new(now, settings, false, rng)
		};
		(peer, connection)
	}

	/// Whether a caller has yet to hear whether it is connected.
	pub(super) fn waits(&self) -> bool {
		self.calling.is_some()
	}

	/// Whether a caller was refused.
	pub(super) fn refused(&self) -> bool {
		self.closed && self.connection.is_none()
	}

	pub(super) fn handle(&mut self, now: Instant, datagram: &[u8], out: &mut Vec<Packet>) {
		let packet = Packet::parse(&mut &datagram[..], false).expect("the caller sends valid SRT");
		if let Some(connection) = &mut self.connection {
			connection.handle_packet_input(now, Ok((packet, self.remote)));
			return;
		}
		assert!(!self.closed, "a refused caller hears nothing more");
		if let Some(connect) = self.calling.take() {
			match connect.handle_packet(Ok((packet, self.remote)), now) {
				ConclusionStep::Connected(connection) => self.connection = Some(DuplexConnection::new(connection)),
				ConclusionStep::Rejected(reject) => {
					assert_eq!(reject.reason(), CoreRejectReason::Close.into());
					self.closed = true;
				}
				step => panic!("the first datagram answers the caller, not {step:?}"),
			}
			return;
		}
		let mut input = listener::Input::Packet(Ok((packet, CALLER.into())));
		loop {
			let action = self.listener.handle_input(now, input);
			let next = NextInputContext::for_action(&action);
			match action {
				listener::Action::SendPacket((packet, _)) => out.push(packet),
				listener::Action::RejectConnection(_, _, (packet, _)) => out.push(packet),
				listener::Action::RequestAccess(id, _) => {
					let answer = match self.refuse {
						true => AccessControlResponse::Rejected(RejectReason::User(4000)),
						false => AccessControlResponse::Accepted(None),
					};
					input = listener::Input::AccessResponse(Some((id, answer)));
					continue;
				}
				listener::Action::OpenConnection(_, opened) => {
					let (packet, connection) = *opened;
					out.extend(packet.map(|(packet, _)| packet));
					self.connection = Some(DuplexConnection::new(connection));
				}
				_ => return,
			}
			input = next.input_from(Ok::<(), ()>(()));
		}
	}

	pub(super) fn drive(&mut self, now: Instant, out: &mut Vec<Packet>) -> Option<Instant> {
		let connection = self.connection.as_mut()?;
		let wake = connection.check_timers(now);
		out.extend(std::iter::from_fn(|| connection.next_packet(now)).map(|(packet, _)| packet));
		while connection.next_data(now).is_some() {}
		connection.is_open().then_some(wake)
	}
}

struct Run {
	session: Session,
	rng: StdRng,
	now: Instant,
	old: Dialed,
	new: Connection,
	peer: Peer,
	/// Datagrams in flight, by arrival, and whether they go to the caller.
	flight: VecDeque<(Instant, bool, Vec<u8>)>,
	cut: bool,
	reading: bool,
	budget: u64,
	/// Every datagram that reached the caller, for [`Op::Corrupt`].
	heard: Vec<Vec<u8>>,
	/// When the caller wakes next, unless it is over.
	wake: Option<Instant>,
	peer_wake: Option<Instant>,
	events: Vec<Event>,
	joined: bool,
	repaired: bool,
	received: usize,
}

impl Run {
	fn new(session: Session) -> Self {
		let now = Instant::from_elapsed(Duration::from_secs(1));
		let config = Config::default()
			.with_latency(session.latency)
			.and_then(|config| config.with_idle_timeout(session.idle_timeout))
			.unwrap();
		let settings = config.settings(session.encryption.map(keys));
		let listener = ConnInitSettings {
			key_settings: session.encryption.map(|direction| {
				keys(match direction {
					MediaDirection::Send => MediaDirection::Receive,
					MediaDirection::Receive => MediaDirection::Send,
				})
			}),
			// So what the caller receives rotates its keys.
			key_refresh: KeyMaterialRefreshSettings::new(16, 4).unwrap(),
			..ConnInitSettings::default()
		};
		let rng = || StdRng::seed_from_u64(session.seed);
		let stream_id = || Some("live".parse().unwrap());
		let (connect, (packet, _)) =
			Connect::new(LISTENER.into(), CALLER.0.into(), settings, stream_id(), &mut rng()).start();
		let dial = Dial {
			remote: LISTENER.into(),
			local: Some(CALLER.0.into()),
			stream_id: stream_id(),
			encryption: session.encryption.map(keys),
		};
		let mut run = Self {
			rng: StdRng::seed_from_u64(session.seed ^ 1),
			now,
			old: Dialed {
				old: Old::Induction(connect),
				queued: Some(packet),
				retry: now.saturating_add(RETRY),
				timeout: now.saturating_add(TIMEOUT),
				aborted: false,
			},
			new: Connection::dial(now, dial, &config, &mut rng()),
			peer: Peer::new(now, listener, session.refuse, &mut rng()),
			flight: VecDeque::new(),
			cut: false,
			reading: true,
			budget: u64::MAX,
			heard: Vec::new(),
			wake: None,
			peer_wake: None,
			events: Vec::new(),
			joined: false,
			repaired: false,
			received: 0,
			session,
		};
		run.turn();
		run
	}

	/// Put `datagrams` in flight, less what the network loses.
	fn carry(&mut self, to_caller: bool, datagrams: impl IntoIterator<Item = Vec<u8>>) {
		for datagram in datagrams {
			if !self.cut && !self.rng.random_bool(self.session.loss) {
				let at = self.now.saturating_add(self.session.delay);
				self.flight.push_back((at, to_caller, datagram));
			}
		}
	}

	fn hear(&mut self, remote: SocketAddr, datagram: Vec<u8>) {
		self.old.handle(self.now, remote, &datagram);
		self.new
			.handle(self.now, Received::new(remote, Some(CALLER.0.into()), &datagram[..]));
		self.heard.push(datagram);
	}

	/// Drive both callers as a driver does after any input, comparing everything they return.
	fn turn(&mut self) {
		let now = self.now;
		self.old.handle_timeout(now);
		self.new.handle_timeout(now);

		let sent = self.old.transmit(now, self.budget);
		let (mut left, mut buf, mut joined) = (self.budget, Vec::new(), Vec::new());
		while let Some(transmit) = self.new.poll_transmit(now, left, self.session.max_datagrams, &mut buf) {
			assert_eq!(
				(transmit.remote, transmit.local),
				(LISTENER.into(), Some(CALLER.0.into()))
			);
			let segments: Vec<_> = buf
				.chunks(transmit.segment_size.unwrap_or(buf.len()))
				.map(<[u8]>::to_vec)
				.collect();
			assert_eq!(segments.len() > 1, transmit.segment_size.is_some());
			assert!(segments.len() <= self.session.max_datagrams && buf.len() <= MAX_TRANSMIT);
			self.joined |= segments.len() > 1;
			self.repaired |= transmit.retransmitted > 0;
			left = left.checked_sub(transmit.retransmitted).expect("within the budget");
			joined.extend(segments);
		}
		assert_eq!(joined, sent, "the datagrams differ at {now:?}");
		self.carry(false, joined);

		if self.reading {
			let old: Vec<_> = match &mut self.old.old {
				Old::Open(connection) => std::iter::from_fn(|| connection.next_data(now)).collect(),
				_ => Vec::new(),
			};
			let new: Vec<_> = std::iter::from_fn(|| self.new.poll_recv(now)).collect();
			self.received += new.len();
			assert_eq!(new, old, "the payloads differ at {now:?}");
		}

		self.events.extend(std::iter::from_fn(|| self.new.poll_event()));
		let ended = match self.events.last() {
			Some(Event::Closed(Reason::Handshake(HandshakeError::Unsupported(_)))) => Some(Reason::Handshake(
				HandshakeError::Unsupported(crate::Unsupported::Filter),
			)),
			Some(Event::Closed(Reason::Handshake(HandshakeError::PacketSize(_)))) => {
				Some(Reason::Handshake(HandshakeError::PacketSize(0)))
			}
			Some(Event::Closed(reason)) => Some(*reason),
			_ => None,
		};
		assert_eq!(ended, self.old.reason(), "one ended without the other at {now:?}");

		self.wake = match &self.old.old {
			Old::Induction(_) | Old::Conclusion(_) => Some(self.old.retry.min(self.old.timeout)),
			Old::Open(connection) if connection.is_open() => {
				assert_eq!(self.new.stats(now), connection.snapshot(now));
				// A payload left unread had its wake.
				let unread = connection.next_release().is_some_and(|release| release <= now);
				assert!(!(unread && self.reading), "a due payload went unread");
				Some(connection.next_timer(now, !unread))
			}
			_ => None,
		};
		assert_eq!(self.new.poll_timeout(), self.wake, "the wakes differ at {now:?}");
	}

	fn turn_peer(&mut self, mut out: Vec<Packet>) {
		self.peer_wake = self.peer.drive(self.now, &mut out);
		let datagrams: Vec<_> = out.iter().map(serialize).collect();
		self.carry(true, datagrams);
	}

	/// Run the session until `until`, or until the caller is over.
	fn run(&mut self, until: Instant) {
		for step in 0.. {
			assert!(step < 200_000, "the session spins at {:?}", self.now);
			let arrival = self.flight.front().map(|(at, ..)| *at);
			let next = [arrival, self.wake, self.peer_wake].into_iter().flatten().min();
			let Some(next) = next.filter(|next| *next <= until) else {
				break;
			};
			self.now = self.now.max(next);
			if arrival.is_some_and(|at| at <= self.now) {
				let (_, to_caller, datagram) = self.flight.pop_front().expect("in flight");
				if to_caller {
					self.hear(LISTENER.into(), datagram);
					self.turn();
				} else {
					let mut out = Vec::new();
					self.peer.handle(self.now, &datagram, &mut out);
					self.turn_peer(out);
				}
				continue;
			}
			if self.wake.is_some_and(|at| at <= self.now) {
				self.turn();
			}
			if self.peer_wake.is_some_and(|at| at <= self.now) {
				self.turn_peer(Vec::new());
			}
		}
		self.now = until;
	}

	fn send(&mut self, payload: Bytes) {
		let now = self.now;
		let expected = match &mut self.old.old {
			Old::Induction(_) | Old::Conclusion(_) => Err(SendError::Connecting),
			Old::Open(connection) if connection.close_cause().is_none() => match connection.is_receive_only() {
				true => Err(SendError::ReceiveOnly),
				false => {
					connection.handle_data_input(now, Some((now, payload.clone())));
					Ok(())
				}
			},
			_ => Err(SendError::Closed),
		};
		assert_eq!(self.new.send(now, now, payload), expected);
	}

	fn apply(&mut self, op: Op) {
		let now = self.now;
		match op {
			Op::Send { length, count } => {
				for index in 0..count {
					self.send(vec![index as u8; length].into());
				}
			}
			Op::PeerSend { length, count } => {
				if self.session.encryption != Some(MediaDirection::Send)
					&& let Some(connection) = self.peer.connection.as_mut().filter(|_| !self.peer.closed)
				{
					for index in 0..count {
						connection.handle_data_input(now, Some((now, vec![index as u8; length].into())));
					}
					self.turn_peer(Vec::new());
				}
			}
			Op::Read(reading) => self.reading = reading,
			Op::Budget(budget) => self.budget = budget,
			Op::Cut(cut) => self.cut = cut,
			Op::Corrupt { index, stranger } => {
				let Some(datagram) = self.heard.last() else { return };
				let mut datagram = datagram.clone();
				let index = index % datagram.len();
				datagram[index] ^= 0x55;
				let from = if stranger { STRANGER } else { LISTENER };
				self.hear(from.into(), datagram);
			}
			Op::Close => {
				match &mut self.old.old {
					Old::Open(connection) => connection.handle_data_input(now, None),
					_ => self.old.end(Reason::Local),
				}
				self.new.close(now);
			}
			Op::Abort => {
				match &mut self.old.old {
					Old::Open(connection) => {
						self.old.aborted |= connection.close_cause().is_none();
						connection.abort(now);
					}
					_ => self.old.end(Reason::Aborted),
				}
				self.new.abort(now);
			}
			Op::PeerClose => {
				if let Some(connection) = &mut self.peer.connection {
					self.peer.closed = true;
					connection.handle_data_input(now, None);
					self.turn_peer(Vec::new());
				}
			}
		}
		self.turn();
	}

	/// Run every step, then close and let the session end.
	fn finish(mut self) -> Self {
		for (gap, op) in std::mem::take(&mut self.session.ops) {
			self.run(self.now.saturating_add(gap));
			self.apply(op);
		}
		self.apply(Op::Close);
		self.run(self.now.saturating_add(Duration::from_secs(30)));
		assert!(self.new.poll_timeout().is_none(), "the connection never ended");
		let closed = self.events.iter().filter(|event| matches!(event, Event::Closed(_)));
		assert_eq!(closed.count(), 1, "{:?}", self.events);
		assert!(
			matches!(self.events.last(), Some(Event::Closed(_))),
			"{:?}",
			self.events
		);
		self
	}
}

proptest! {
	#![proptest_config(ProptestConfig::with_cases(192))]

	#[test]
	fn matches_the_old_api(session in session()) {
		Run::new(session).finish();
	}
}

/// The generated sessions reach what they are meant to compare.
#[test]
fn sessions_cover_the_protocol() {
	use proptest::{strategy::ValueTree, test_runner::TestRunner};

	let mut runner = TestRunner::deterministic();
	let (mut joined, mut repaired, mut received) = (0, 0, 0);
	let mut reasons = Vec::new();
	for _ in 0..100 {
		let run = Run::new(session().new_tree(&mut runner).unwrap().current()).finish();
		joined += usize::from(run.joined);
		repaired += usize::from(run.repaired);
		received += usize::from(run.received > 0);
		if let Some(Event::Closed(reason)) = run.events.last()
			&& !reasons.contains(reason)
		{
			reasons.push(*reason);
		}
	}
	assert!(
		joined > 0 && repaired > 0 && received > 0,
		"{joined} {repaired} {received}"
	);
	for reason in [
		Reason::Local,
		Reason::Aborted,
		Reason::Shutdown,
		Reason::PeerIdle,
		Reason::Refused(RejectReason::User(4000)),
	] {
		assert!(
			reasons.contains(&reason),
			"no session ended with {reason:?}: {reasons:?}"
		);
	}
}
