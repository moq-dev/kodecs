//! Runs a [`Listener`] in step with the API it replaces, a [`MultiplexListener`] and the
//! [`DuplexConnection`]s it opens driven as moq-srt drives them, against the same callers. Given the
//! same datagrams at the same times, both send the same datagrams, ask about the same callers, refuse
//! them for the same reasons, route and release the same media, and remember the same callers.
//!
//! They differ in who sends an accepted caller its response: the new connection does, and counts it.
//! `test` covers a driver slow to send it, and one that aborts first.

use std::collections::BTreeMap;

use proptest::prelude::*;
use rand::{RngExt, SeedableRng, rngs::StdRng};

use super::*;
use crate::{
	conn::{Dial, Event},
	connection::DuplexConnection,
	options::MediaDirection,
};

const LISTENER: ([u8; 4], u16) = ([127, 0, 0, 1], 2000);
const HOST: [u8; 4] = [127, 0, 0, 1];
/// The ports callers dial from.
const PORTS: u16 = 3;

#[derive(Clone, Copy, Debug)]
enum Answer {
	/// Accept, with the passphrase the caller has or not.
	Accept {
		matching: bool,
	},
	Reject,
	Ignore,
	/// Never answer.
	Forget,
}

#[derive(Clone, Copy, Debug)]
enum Op {
	/// A caller dials from this port, in place of any before it.
	Dial {
		port: u16,
		encrypted: bool,
	},
	/// The driver answers one of the callers waiting.
	Answer(usize, Answer),
	/// Every open caller, or every open connection, sends some media.
	Send {
		callers: bool,
		count: usize,
	},
	/// The caller at this port, or every connection to it, ends its stream.
	Close {
		port: u16,
		caller: bool,
	},
	/// A datagram some caller sent arrives again, from any port, with a byte changed or not.
	Replay {
		index: usize,
		port: u16,
		flip: Option<usize>,
	},
	Wait(Duration),
}

#[derive(Clone, Debug)]
struct Session {
	seed: u64,
	loss: f64,
	ops: Vec<Op>,
}

fn session() -> impl Strategy<Value = Session> {
	let port = 0..PORTS;
	let answer = prop_oneof![
		8 => any::<bool>().prop_map(|bit| Answer::Accept { matching: bit }),
		4 => Just(Answer::Accept { matching: true }),
		2 => Just(Answer::Reject),
		2 => Just(Answer::Ignore),
		1 => Just(Answer::Forget),
	];
	let op = prop_oneof![
		6 => (port.clone(), any::<bool>()).prop_map(|(port, encrypted)| Op::Dial { port, encrypted }),
		8 => (any::<usize>(), answer).prop_map(|(index, answer)| Op::Answer(index, answer)),
		4 => (any::<bool>(), 1usize..8).prop_map(|(callers, count)| Op::Send { callers, count }),
		1 => (port.clone(), any::<bool>()).prop_map(|(port, caller)| Op::Close { port, caller }),
		4 => (any::<usize>(), port, proptest::option::of(0usize..200))
			.prop_map(|(index, port, flip)| Op::Replay { index, port, flip }),
		8 => (0u64..400).prop_map(|millis| Op::Wait(Duration::from_millis(millis))),
		1 => (0u64..130).prop_map(|secs| Op::Wait(Duration::from_secs(secs))),
	];
	(
		any::<u64>(),
		prop_oneof![Just(0.0), Just(0.2)],
		proptest::collection::vec(op, 1..60),
	)
		.prop_map(|(seed, loss, ops)| Session { seed, loss, ops })
}

fn keys(passphrase: &str, direction: MediaDirection) -> Encryption {
	Encryption {
		direction,
		key_size: KeySize::AES192,
		passphrase: passphrase.to_string().try_into().unwrap(),
	}
}

fn serialize(packet: &Packet) -> Vec<u8> {
	let mut bytes = Vec::new();
	packet.serialize(&mut bytes);
	bytes
}

type Datagram = (SocketAddr, Vec<u8>);

/// How the driver's answer went.
#[derive(Debug, PartialEq)]
enum Answered {
	Opened(SessionId),
	Refused(RejectReason),
	Nothing,
}

/// The API [`Listener`] replaces, with the driver's half of it.
struct Old {
	listener: MultiplexListener,
	/// Each connection, and the size of the response the driver sent for it.
	connections: BTreeMap<u64, (DuplexConnection, u64)>,
	sent: Vec<Datagram>,
}

impl Old {
	/// Run the listener from `input` until it waits, returning the caller it asks about and the
	/// connection it passes a packet to, and how an answer went.
	fn drive(&mut self, now: Instant, mut input: Input) -> (Option<SessionId>, Option<SessionId>, Answered) {
		let (mut asked, mut routed, mut answered) = (None, None, Answered::Nothing);
		loop {
			let action = self.listener.handle_input(now, input);
			let next = NextInputContext::for_action(&action);
			match action {
				Action::SendPacket((packet, to)) => self.sent.push((to, serialize(&packet))),
				Action::RejectConnection(_, reason, (packet, to)) => {
					answered = Answered::Refused(reason);
					self.sent.push((to, serialize(&packet)));
				}
				Action::RequestAccess(id, _) => asked = Some(id),
				Action::OpenConnection(id, opened) => {
					let (response, opened) = *opened;
					let (packet, to) = response.expect("a response");
					self.sent.push((to, serialize(&packet)));
					let size = packet.wire_size() as u64;
					self.connections.insert(id.1, (DuplexConnection::new(opened), size));
					answered = Answered::Opened(id);
				}
				Action::DelegatePacket(id, packet) => {
					let (connection, _) = self.connections.get_mut(&id.1).expect("open");
					connection.handle_packet_input(now, Ok(packet));
					routed = Some(id);
				}
				Action::DropConnection(_) | Action::UpdateStatistics(_) => {}
				Action::WaitForInput | Action::Close => return (asked, routed, answered),
			}
			input = next.input_from(Ok::<(), ()>(()));
		}
	}
}

struct Caller {
	connection: Connection,
	encrypted: bool,
	open: bool,
	received: usize,
}

struct Run {
	session: Session,
	rng: StdRng,
	now: Instant,
	old: Old,
	new: Listener,
	connections: BTreeMap<u64, (ConnectionId, Connection)>,
	/// The callers waiting, and whether each has a passphrase.
	waiting: Vec<(Incoming, bool)>,
	callers: BTreeMap<u16, Caller>,
	/// Every datagram a caller sent.
	heard: Vec<Vec<u8>>,
	wake: Option<Instant>,
	seen: Seen,
}

/// What a session reached.
#[derive(Clone, Copy, Debug, Default)]
struct Seen {
	opened: usize,
	refused: usize,
	/// Answers that came too late.
	expired: usize,
	/// Two connections at one address.
	restarted: usize,
	/// Payloads that arrived each way.
	from_callers: usize,
	to_callers: usize,
	closed: usize,
}

impl Run {
	fn new(session: Session) -> Self {
		let now = Instant::from_elapsed(Duration::from_secs(1));
		let config = Config::default();
		let rng = || StdRng::seed_from_u64(session.seed);
		Self {
			rng: StdRng::seed_from_u64(session.seed ^ 1),
			now,
			old: Old {
				listener: MultiplexListener::new(now, LISTENER.into(), config.settings(None), &mut rng()),
				connections: BTreeMap::new(),
				sent: Vec::new(),
			},
			new: Listener::new(now, &config, &mut rng()),
			connections: BTreeMap::new(),
			waiting: Vec::new(),
			callers: BTreeMap::new(),
			heard: Vec::new(),
			wake: None,
			seen: Seen::default(),
			session,
		}
	}

	/// Hand both listeners a caller's datagram.
	fn hear(&mut self, from: SocketAddr, datagram: &[u8]) {
		let now = self.now;
		let packet = Packet::parse(&mut &datagram[..], false)
			.map(|packet| (packet, from))
			.map_err(ReceivePacketError::Parse);
		let (asked, routed, _) = self.old.drive(now, Input::Packet(packet));
		match self.new.handle(now, Received::new(from, None, datagram)) {
			Some(ListenerEvent::Incoming(incoming)) => {
				assert_eq!((Some(incoming.id), None), (asked, routed));
				assert!(incoming.key_size().is_none_or(|size| size == KeySize::AES192));
				let encrypted = incoming.key_size().is_some();
				self.waiting.push((incoming, encrypted));
			}
			Some(ListenerEvent::Connection(id, received)) => {
				assert_eq!((None, Some(id.0)), (asked, routed));
				let (_, connection) = self.connections.get_mut(&id.0.1).expect("open");
				connection.handle(now, received);
			}
			None => assert_eq!((None, None), (asked, routed)),
		}
	}

	fn answer(&mut self, index: usize, answer: Answer) {
		if self.waiting.is_empty() {
			return;
		}
		let (incoming, encrypted) = self.waiting.swap_remove(index % self.waiting.len());
		let (now, id) = (self.now, incoming.id);
		let old = |response| Input::AccessResponse(Some((id, response)));
		match answer {
			Answer::Accept { matching } => {
				let encryption = match (encrypted, matching) {
					(true, true) => Some(keys("the passphrase", MediaDirection::Receive)),
					(true, false) => Some(keys("not the passphrase", MediaDirection::Receive)),
					(false, true) => None,
					(false, false) => Some(keys("the passphrase", MediaDirection::Receive)),
				};
				let response = AccessControlResponse::Accepted(encryption.clone());
				let (_, _, expected) = self.old.drive(now, old(response));
				let answered = match self.new.accept(now, incoming, encryption) {
					Ok((id, connection)) => {
						self.connections.insert(id.0.1, (id, connection));
						let from = id.0.0;
						let here = self.connections.values().filter(|(id, _)| id.0.0 == from);
						self.seen.restarted += usize::from(here.count() > 1);
						self.seen.opened += 1;
						Answered::Opened(id.0)
					}
					Err(AcceptError::Refused(reason)) => {
						self.seen.refused += 1;
						Answered::Refused(reason)
					}
					Err(AcceptError::Expired) => {
						self.seen.expired += 1;
						Answered::Nothing
					}
				};
				assert_eq!(answered, expected);
			}
			Answer::Reject => {
				let reason = RejectReason::User(4_000);
				self.old.drive(now, old(AccessControlResponse::Rejected(reason)));
				self.new.reject(incoming, reason);
			}
			Answer::Ignore => {
				self.old.drive(now, Input::Failure(ResultOf::RequestAccess(id)));
				self.new.ignore(incoming);
			}
			Answer::Forget => {}
		}
	}

	/// Drive both listeners and their connections as a driver does after any input, comparing
	/// everything they return, and the callers, until nobody has anything left to send now.
	fn turn(&mut self) {
		loop {
			let sent = self.turn_listeners();
			for (to, datagram) in &sent {
				if !self.lost()
					&& let Some(caller) = self.callers.get_mut(&to.port())
				{
					let received = Received::new(LISTENER.into(), None, &datagram[..]);
					caller.connection.handle(self.now, received);
				}
			}
			let heard = self.turn_callers();
			if sent.is_empty() && heard.is_empty() {
				return;
			}
			for (from, datagram) in heard {
				if !self.lost() {
					self.hear(from, &datagram);
				}
				self.heard.push(datagram);
			}
		}
	}

	fn lost(&mut self) -> bool {
		self.rng.random_bool(self.session.loss)
	}

	fn turn_listeners(&mut self) -> Vec<Datagram> {
		let now = self.now;
		self.old.drive(now, Input::Timer);
		self.new.handle_timeout(now);
		self.new.inner.assert_bounded(now);

		let mut sent = Vec::new();
		let mut buf = Vec::new();
		while let Some(transmit) = self.new.poll_transmit(&mut buf) {
			sent.push((transmit.remote, buf.clone()));
		}
		self.wake = self.new.poll_timeout();

		assert!(self.connections.keys().eq(self.old.connections.keys()));
		let mut over = Vec::new();
		for ((id, new), (old, response)) in self.connections.values_mut().zip(self.old.connections.values_mut()) {
			old.check_timers(now);
			new.handle_timeout(now);
			while let Some((packet, to)) = old.next_packet(now) {
				self.old.sent.push((to, serialize(&packet)));
			}
			while let Some(transmit) = new.poll_transmit(now, u64::MAX, 1, &mut buf) {
				sent.push((transmit.remote, buf.clone()));
			}
			let released: Vec<_> = std::iter::from_fn(|| new.poll_recv(now)).collect();
			assert!(released.iter().cloned().eq(std::iter::from_fn(|| old.next_data(now))));
			self.seen.from_callers += released.len();
			// A connection counts the response it sends itself.
			let mut stats = old.snapshot(now);
			stats.tx_all_packets += 1;
			stats.tx_all_bytes += *response;
			assert_eq!(new.stats(now), stats);
			let events: Vec<_> = std::iter::from_fn(|| new.poll_event()).collect();
			let closed = matches!(events.last(), Some(Event::Closed(_)));
			assert_eq!(closed, !old.is_open());
			if closed {
				over.push(*id);
				continue;
			}
			let wake = old.next_timer(now, true);
			assert_eq!(new.poll_timeout(), Some(wake));
			self.wake = self.wake.into_iter().chain([wake]).min();
		}
		for id in over {
			self.seen.closed += 1;
			self.connections.remove(&id.0.1);
			self.old.connections.remove(&id.0.1);
			self.old.drive(now, Input::Success(ResultOf::DropConnection(id.0)));
			self.new.remove(id);
		}

		// The old API sends a response as it accepts, and the new one as its connection is driven.
		let mut expected = std::mem::take(&mut self.old.sent);
		expected.sort();
		let mut ordered = sent.clone();
		ordered.sort();
		assert_eq!(ordered, expected, "the datagrams differ at {now:?}");
		assert_eq!(self.new.inner.deadlines, self.old.listener.deadlines);
		assert_eq!(self.new.stats(), self.old.listener.stats);
		sent
	}

	fn turn_callers(&mut self) -> Vec<Datagram> {
		let now = self.now;
		let mut sent = Vec::new();
		let mut buf = Vec::new();
		for (port, caller) in &mut self.callers {
			let connection = &mut caller.connection;
			connection.handle_timeout(now);
			while connection.poll_transmit(now, u64::MAX, 1, &mut buf).is_some() {
				sent.push(((HOST, *port).into(), buf.clone()));
			}
			let received = std::iter::from_fn(|| connection.poll_recv(now)).count();
			caller.received += received;
			self.seen.to_callers += received;
			while let Some(event) = connection.poll_event() {
				caller.open = matches!(event, Event::Connected(_));
			}
			self.wake = self.wake.into_iter().chain(connection.poll_timeout()).min();
		}
		sent
	}

	fn apply(&mut self, op: Op) {
		let now = self.now;
		match op {
			Op::Dial { port, encrypted } => {
				let dial = Dial {
					remote: LISTENER.into(),
					local: None,
					stream_id: None,
					encryption: encrypted.then(|| keys("the passphrase", MediaDirection::Send)),
				};
				let caller = Caller {
					connection: Connection::dial(now, dial, &Config::default(), &mut self.rng),
					encrypted,
					open: false,
					received: 0,
				};
				self.callers.insert(port, caller);
			}
			Op::Answer(index, answer) => self.answer(index, answer),
			Op::Send { callers, count } => {
				for index in 0..count {
					let payload = bytes::Bytes::from(vec![index as u8; 700]);
					if callers {
						for caller in self.callers.values_mut().filter(|caller| caller.open) {
							let _ = caller.connection.send(now, now, payload.clone());
						}
						continue;
					}
					for ((_, new), (old, _)) in self.connections.values_mut().zip(self.old.connections.values_mut()) {
						if new.send(now, now, payload.clone()).is_ok() {
							old.handle_data_input(now, Some((now, payload.clone())));
						}
					}
				}
			}
			Op::Close { port, caller: true } => {
				if let Some(caller) = self.callers.get_mut(&port) {
					caller.connection.close(now);
				}
			}
			Op::Close { port, caller: false } => {
				let connections = self.connections.values_mut();
				for ((id, new), (old, _)) in connections.zip(self.old.connections.values_mut()) {
					if id.0.0.port() == port {
						new.close(now);
						old.handle_data_input(now, None);
					}
				}
			}
			Op::Replay { index, port, flip } => {
				if self.heard.is_empty() {
					return;
				}
				let mut datagram = self.heard[index % self.heard.len()].clone();
				if let Some(flip) = flip {
					let at = flip % datagram.len();
					datagram[at] ^= 0x55;
				}
				self.hear((HOST, port).into(), &datagram);
			}
			Op::Wait(time) => {
				let until = now.saturating_add(time);
				let mut wakes = 0;
				while let Some(wake) = self.wake.filter(|wake| *wake < until) {
					wakes += 1;
					assert!(wakes < 200_000, "the session spins at {:?}", self.now);
					self.now = self.now.max(wake);
					self.turn();
				}
				self.now = until;
			}
		}
		self.turn();
	}

	fn finish(mut self) -> Seen {
		for op in std::mem::take(&mut self.session.ops) {
			self.apply(op);
		}
		// Nothing is remembered once everyone is gone and every cookie has expired.
		for caller in self.callers.values_mut() {
			assert!(caller.received == 0 || !caller.encrypted, "media went the wrong way");
			caller.connection.disconnect(self.now);
		}
		self.apply(Op::Wait(Duration::from_secs(200)));
		assert!(self.connections.is_empty() && self.new.inner.callers.is_empty());
		assert_eq!(self.new.poll_timeout(), None);
		self.seen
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
fn sessions_cover_the_listener() {
	use proptest::{strategy::ValueTree, test_runner::TestRunner};

	let mut runner = TestRunner::deterministic();
	let mut total = [0; 7];
	for _ in 0..100 {
		let seen = Run::new(session().new_tree(&mut runner).unwrap().current()).finish();
		let counts = [
			seen.opened,
			seen.refused,
			seen.expired,
			seen.restarted,
			seen.from_callers,
			seen.to_callers,
			seen.closed,
		];
		for (total, count) in total.iter_mut().zip(counts) {
			*total += count;
		}
	}
	assert!(total.iter().all(|count| *count > 0), "{total:?}");
}
