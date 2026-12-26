//! Generated sessions between a [`Listener`] and callers that come, go, and restart, over a network
//! that loses, repeats, corrupts, and forges datagrams, with drivers that stall. Whatever happens,
//! each payload arrives at most once, in order, and only at its own peer; every connection ends
//! once and stays silent after; no timer spins; and the listener forgets everyone.

use std::{
	collections::{BTreeMap, HashMap, VecDeque},
	net::SocketAddr,
	time::Duration,
};

use bytes::Bytes;
use proptest::{prelude::*, strategy::ValueTree, test_runner::TestRunner};
use rand::{RngExt, SeedableRng, rngs::StdRng};

use super::peer::{LISTENER, seed};
use crate::{
	AcceptError, Config, Connection, ConnectionId, Dial, Encryption, Event, Incoming, Instant, KeySize, Listener,
	ListenerEvent, MediaDirection, Reason, Received, SendError, access::RejectReason, packet::TimeSpan,
};

const HOST: [u8; 4] = [127, 0, 0, 2];
/// The ports callers dial from. The one after them is a stranger's.
const PORTS: u16 = 3;
/// The most bytes one UDP send carries over IPv4.
const MAX_TRANSMIT: usize = 65_507;
const REJECTED: RejectReason = RejectReason::User(4_000);

/// What the listener's driver does with a caller.
#[derive(Clone, Copy, Debug)]
enum Answer {
	/// Accept, with the encryption the caller asks for or not.
	Accept {
		matching: bool,
	},
	Reject,
	Ignore,
	/// Leave it waiting for an [`Op::Answer`].
	Later,
}

#[derive(Clone, Copy, Debug)]
enum How {
	Close,
	Abort,
	Disconnect,
}

/// Which ends of the connections at a port an [`Op`] is about.
#[derive(Clone, Copy, Debug)]
struct Side {
	port: u16,
	caller: bool,
}

#[derive(Clone, Copy, Debug)]
enum Op {
	/// A caller dials, in place of any at its port before it.
	Dial {
		port: u16,
		encryption: Option<MediaDirection>,
		answer: Answer,
	},
	/// The listener's driver answers one of the callers waiting.
	Answer(usize, Answer),
	Send {
		side: Side,
		words: usize,
		count: usize,
	},
	End(Side, How),
	/// These applications stop or resume reading.
	Read {
		callers: bool,
		reading: bool,
	},
	/// Repairs may cost each connection this many payload bytes a turn.
	Budget(u64),
	/// The network carries nothing, or resumes.
	Cut(bool),
	/// A datagram that arrived arrives again, from its address or another, with a byte changed if
	/// the session corrupts any.
	Replay {
		index: usize,
		from: Option<u16>,
		flip: usize,
	},
}

#[derive(Clone, Debug)]
struct Session {
	seed: u64,
	loss: f64,
	/// Whether the network loses and changes nothing and no driver stalls or ends a connection, so all
	/// media arrives, and on time whatever the network repeats.
	clean: bool,
	/// Whether a replayed datagram has a byte changed. SRT can't tell, so media can then be wrong.
	corrupt: bool,
	delay: Duration,
	latency: Duration,
	idle_timeout: Duration,
	max_datagrams: usize,
	/// Each step and the time since the one before.
	ops: Vec<(Duration, Op)>,
}

fn session() -> impl Strategy<Value = Session> {
	let port = 0..PORTS;
	let side = (port.clone(), any::<bool>()).prop_map(|(port, caller)| Side { port, caller });
	let answer = prop_oneof![
		12 => Just(Answer::Accept { matching: true }),
		1 => Just(Answer::Accept { matching: false }),
		1 => Just(Answer::Reject),
		1 => Just(Answer::Ignore),
		3 => Just(Answer::Later),
	];
	let encryption = prop_oneof![
		2 => Just(None),
		1 => Just(Some(MediaDirection::Send)),
		1 => Just(Some(MediaDirection::Receive)),
	];
	let how = prop_oneof![Just(How::Close), Just(How::Abort), Just(How::Disconnect)];
	// Words of media: one full packet, less, or several.
	let words = prop_oneof![4 => Just(329usize), 2 => 0usize..329, 1 => 330usize..1_500];
	let budget = prop_oneof![Just(0u64), Just(1_316), 0u64..6_000, Just(u64::MAX)];
	let op = prop_oneof![
		10 => (port, encryption, answer.clone())
			.prop_map(|(port, encryption, answer)| Op::Dial { port, encryption, answer }),
		4 => (any::<usize>(), answer).prop_map(|(index, answer)| Op::Answer(index, answer)),
		40 => (side.clone(), words, 1usize..24).prop_map(|(side, words, count)| Op::Send { side, words, count }),
		3 => (side, how).prop_map(|(side, how)| Op::End(side, how)),
		2 => (any::<bool>(), any::<bool>()).prop_map(|(callers, reading)| Op::Read { callers, reading }),
		3 => budget.prop_map(Op::Budget),
		3 => prop_oneof![1 => Just(true), 3 => Just(false)].prop_map(Op::Cut),
		8 => (any::<usize>(), proptest::option::of(0..=PORTS), any::<usize>())
			.prop_map(|(index, from, flip)| Op::Replay { index, from, flip }),
	];
	// Mostly bursts and frame times, and now and then a wait past a deadline.
	let gap = prop_oneof![
		20 => Just(Duration::ZERO),
		20 => (0u64..20_000).prop_map(Duration::from_micros),
		5 => (0u64..1_500).prop_map(Duration::from_millis),
		1 => (0u64..130).prop_map(Duration::from_secs),
	];
	(
		any::<u64>(),
		prop_oneof![Just(0.0), Just(0.05), Just(0.3)],
		(proptest::bool::weighted(0.3), any::<bool>()),
		(0u64..60).prop_map(Duration::from_millis),
		(0u64..300).prop_map(Duration::from_millis),
		prop_oneof![3 => Just(5_000u64), 1 => 1u64..2_000].prop_map(Duration::from_millis),
		1usize..40,
		proptest::collection::vec((gap, op), 1..100),
	)
		.prop_map(
			|(seed, loss, (clean, corrupt), delay, latency, idle_timeout, max_datagrams, ops)| Session {
				seed,
				loss,
				clean,
				corrupt,
				delay,
				latency,
				idle_timeout,
				max_datagrams,
				ops,
			},
		)
		.prop_map(|mut session| {
			if session.clean {
				session.loss = 0.0;
				session.corrupt = false;
				session.idle_timeout = Duration::from_secs(5);
				// Allow a paced backlog to drain without triggering too-late drops.
				session.latency = Duration::from_secs(5);
				let harmless = |op: &Op| {
					matches!(
						op,
						Op::Dial { .. } | Op::Answer(..) | Op::Send { .. } | Op::Replay { .. }
					)
				};
				session.ops.retain(|(_, op)| harmless(op));
				// An ignored caller is forgotten, so an old copy of its conclusion can open its session, and
				// sets the clock late.
				for (_, op) in &mut session.ops {
					if let Op::Dial { answer, .. } | Op::Answer(_, answer) = op
						&& matches!(answer, Answer::Ignore)
					{
						*answer = Answer::Later;
					}
				}
			}
			session
		})
}

fn keys(passphrase: &str, direction: MediaDirection) -> Encryption {
	Encryption {
		direction,
		key_size: KeySize::AES192,
		passphrase: passphrase.to_string().try_into().unwrap(),
	}
}

/// One end of a session, with its driver's half of it.
struct End {
	connection: Connection,
	remote: SocketAddr,
	local: SocketAddr,
	/// The caller's port.
	port: u16,
	caller: bool,
	/// Which call it is, counting from the first.
	call: u16,
	encryption: Option<MediaDirection>,
	connected: bool,
	/// Whether its own driver ended it.
	ended: bool,
	closed: Option<Reason>,
	/// The datagrams it has sent.
	sent: u64,
	/// The last payload that arrived.
	last: Option<u32>,
}

impl End {
	/// Send, release, and report all there is, as a driver does after any input.
	fn drive(&mut self, run: &mut World) {
		let now = run.now;
		self.connection.handle_timeout(now);
		self.connection.assert_bounded();

		let (mut left, mut buf) = (run.budget, Vec::new());
		while let Some(transmit) = self
			.connection
			.poll_transmit(now, left, run.session.max_datagrams, &mut buf)
		{
			assert_eq!(self.closed, None, "it sent after it closed");
			assert_eq!((transmit.remote, transmit.local), (self.remote, Some(self.local.ip())));
			let datagrams: Vec<_> = buf.chunks(transmit.segment_size.unwrap_or(buf.len())).collect();
			assert_eq!(datagrams.len() > 1, transmit.segment_size.is_some());
			assert!(datagrams.len() <= run.session.max_datagrams && buf.len() <= MAX_TRANSMIT);
			left = left.checked_sub(transmit.retransmitted).expect("within the budget");
			run.seen.joined += usize::from(datagrams.len() > 1);
			run.seen.repaired += usize::from(transmit.retransmitted > 0);
			self.sent += datagrams.len() as u64;
			for datagram in datagrams {
				run.carry(self.local, self.remote, datagram.to_vec());
			}
		}

		if run.reading[usize::from(self.caller)] {
			while let Some((at, payload)) = self.connection.poll_recv(now) {
				assert_eq!(self.closed, None, "it released media after it closed");
				self.receive(run, at, &payload);
			}
		}

		while let Some(event) = self.connection.poll_event() {
			assert_eq!(self.closed, None, "{event:?} came after it closed");
			match event {
				Event::Connected(_) => {
					assert!(!self.connected, "it connected twice");
					self.connected = true;
				}
				Event::Closed(reason) => {
					self.closed = Some(reason);
					if !run.seen.reasons.contains(&reason) {
						run.seen.reasons.push(reason);
					}
				}
			}
		}
		if !self.caller && self.closed.is_none() {
			assert_eq!(self.connection.stats(now).tx_all_packets, self.sent);
		}

		let wake = self.connection.poll_timeout();
		assert_eq!(
			wake.is_none(),
			self.closed.is_some(),
			"only a closed connection sleeps forever"
		);
		run.wake(wake);
	}

	/// Check that `payload` is a later one its peer sent, whole, and that it never arrived before. On a
	/// clean network, check too that `at` is when the peer sent it, as this side sees its clock: the
	/// link's delay after it did.
	fn receive(&mut self, run: &mut World, at: Instant, payload: &Bytes) {
		run.seen.received[usize::from(self.caller)] += 1;
		if run.session.corrupt || payload.is_empty() {
			return;
		}
		let repeated = u32::from_be_bytes(payload[..4].try_into().unwrap());
		assert!(
			payload.chunks(4).all(|chunk| chunk == repeated.to_be_bytes()),
			"torn media"
		);
		assert_eq!(
			repeated >> 16,
			word(self.call, !self.caller, 0) >> 16,
			"another session's media"
		);
		assert!(self.last <= Some(repeated), "media out of order");
		self.last = Some(repeated);
		let (length, sent) = run.media.remove(&repeated).expect("it arrived again");
		assert_eq!(payload.len(), length, "part of a payload");
		if run.session.clean {
			let arrived = sent.saturating_add(run.session.delay);
			// A timestamp counts whole microseconds.
			let error = TimeSpan::from_interval(arrived, at).as_micros();
			assert!(error.abs() <= 1, "sent at {sent:?}, but read as {at:?}");
			let late = TimeSpan::from_interval(arrived.saturating_add(run.session.latency), run.now);
			assert!(late.as_micros().abs() <= 1, "released {late:?} late");
		}
	}

	fn send(&mut self, run: &mut World, words: usize) {
		run.payloads += 1;
		let word = word(self.call, self.caller, run.payloads);
		let payload = Bytes::from(word.to_be_bytes().repeat(words));
		let length = payload.len();
		match self.connection.send(run.now, run.now, payload) {
			Ok(()) => {
				assert!(self.connected && !self.ended && self.encryption != Some(MediaDirection::Receive));
				// An empty one can't say whose it is.
				if length > 0 {
					run.media.insert(word, (length, run.now));
				}
			}
			Err(SendError::Connecting) => assert!(!self.connected && !self.ended),
			Err(SendError::ReceiveOnly) => assert_eq!(self.encryption, Some(MediaDirection::Receive)),
			Err(SendError::Closed) => {}
		}
	}

	fn end(&mut self, now: Instant, how: How) {
		self.ended = true;
		match how {
			How::Close => self.connection.close(now),
			How::Abort => self.connection.abort(now),
			How::Disconnect => self.connection.disconnect(now),
		}
	}
}

/// What a payload repeats: the call it belongs to, whether the caller sent it, and its number.
fn word(call: u16, caller: bool, number: u16) -> u32 {
	u32::from(call) << 17 | u32::from(caller) << 16 | u32::from(number)
}

/// A datagram in flight, or one that arrived.
#[derive(Clone, Debug)]
struct Datagram {
	from: SocketAddr,
	to: SocketAddr,
	bytes: Vec<u8>,
}

/// What generated sessions reached.
#[derive(Debug, Default)]
struct Seen {
	opened: usize,
	/// Callers refused for encryption that does not match.
	refused: usize,
	/// Answers that came too late.
	expired: usize,
	/// Two connections at one address.
	restarted: usize,
	/// Payloads that arrived at the listener's end, then at the caller's.
	received: [usize; 2],
	/// Transmits of several datagrams, and of repairs.
	joined: usize,
	repaired: usize,
	reasons: Vec<Reason>,
}

/// Everything around the connections.
struct World {
	session: Session,
	rng: StdRng,
	now: Instant,
	flight: VecDeque<(Instant, Datagram)>,
	cut: bool,
	/// Whether the listener's applications read, then whether the callers' do.
	reading: [bool; 2],
	budget: u64,
	/// The length of each payload sent that has yet to arrive, and when it was sent.
	media: HashMap<u32, (usize, Instant)>,
	payloads: u16,
	/// When the first timer is due.
	wake: Option<Instant>,
	seen: Seen,
}

impl World {
	/// Put a datagram in flight unless the network loses it.
	fn carry(&mut self, from: SocketAddr, to: SocketAddr, bytes: Vec<u8>) {
		if !self.cut && !self.rng.random_bool(self.session.loss) {
			let at = self.now.saturating_add(self.session.delay);
			self.flight.push_back((at, Datagram { from, to, bytes }));
		}
	}

	fn wake(&mut self, at: Option<Instant>) {
		self.wake = self.wake.into_iter().chain(at).min();
	}
}

struct Run {
	world: World,
	listener: Listener,
	callers: BTreeMap<u16, End>,
	calls: u16,
	/// What the listener's driver does with whoever calls from each port.
	answers: [Answer; PORTS as usize],
	waiting: Vec<Incoming>,
	connections: Vec<(ConnectionId, End)>,
	/// The datagrams that arrived.
	heard: Vec<Datagram>,
}

impl Run {
	fn new(session: Session) -> Self {
		let now = Instant::from_elapsed(Duration::from_secs(1));
		let mut rng = StdRng::seed_from_u64(session.seed);
		Self {
			listener: Listener::new(now, &config(&session), seed(&mut rng)),
			world: World {
				session,
				rng,
				now,
				flight: VecDeque::new(),
				cut: false,
				reading: [true; 2],
				budget: u64::MAX,
				media: HashMap::new(),
				payloads: 0,
				wake: None,
				seen: Seen::default(),
			},
			callers: BTreeMap::new(),
			calls: 0,
			answers: [Answer::Later; PORTS as usize],
			waiting: Vec::new(),
			connections: Vec::new(),
			heard: Vec::new(),
		}
	}

	fn dial(&mut self, port: u16, encryption: Option<MediaDirection>) {
		self.calls += 1;
		let direction = match encryption {
			None => "both",
			Some(MediaDirection::Send) => "publish",
			Some(MediaDirection::Receive) => "play",
		};
		let dial = Dial {
			remote: LISTENER.into(),
			local: Some(HOST.into()),
			stream_id: Some(format!("{direction} {}", self.calls).parse().unwrap()),
			encryption: encryption.map(|direction| keys("the passphrase", direction)),
		};
		let connection = Connection::dial(
			self.world.now,
			dial,
			&config(&self.world.session),
			seed(&mut self.world.rng),
		);
		let end = End {
			connection,
			remote: LISTENER.into(),
			local: (HOST, port).into(),
			port,
			caller: true,
			call: self.calls,
			encryption,
			connected: false,
			ended: false,
			closed: None,
			sent: 0,
			last: None,
		};
		self.callers.insert(port, end);
	}

	fn answer(&mut self, incoming: Incoming, answer: Answer, at_once: bool) {
		let now = self.world.now;
		let corrupt = self.world.session.corrupt;
		let remote = incoming.remote();
		let matching = match answer {
			Answer::Accept { matching } => matching,
			Answer::Reject => return self.listener.reject(incoming, REJECTED),
			Answer::Ignore => return self.listener.ignore(incoming),
			Answer::Later => return self.waiting.push(incoming),
		};
		let stream_id = incoming.stream_id().unwrap_or_default().to_string();
		let (direction, call) = stream_id.split_once(' ').unwrap_or_default();
		let direction = match direction {
			"publish" => Some(MediaDirection::Receive),
			"play" => Some(MediaDirection::Send),
			_ => None,
		};
		assert!(corrupt || incoming.key_size() == direction.map(|_| KeySize::AES192));
		let encryption = match (direction, matching) {
			(Some(direction), true) => Some(keys("the passphrase", direction)),
			(Some(direction), false) => Some(keys("not the passphrase", direction)),
			(None, true) => None,
			(None, false) => Some(keys("the passphrase", MediaDirection::Receive)),
		};
		// What the driver gives, since a changed stream id can ask for less than the caller's keys do.
		let direction = encryption.as_ref().map(|keys| keys.direction);
		match self.listener.accept(now, incoming, encryption) {
			Ok((id, connection)) => {
				assert!(corrupt || matching, "it accepted the wrong encryption");
				let call = call.parse().unwrap_or_default();
				let mut ends = self.connections.iter().map(|(_, end)| end);
				assert!(corrupt || ends.all(|end| end.call != call), "one call opened twice");
				let restarted = self.connections.iter().any(|(_, end)| end.remote == remote);
				self.world.seen.restarted += usize::from(restarted);
				self.world.seen.opened += 1;
				let end = End {
					connection,
					remote,
					local: LISTENER.into(),
					port: remote.port(),
					caller: false,
					call,
					encryption: direction,
					connected: false,
					ended: false,
					closed: None,
					sent: 0,
					last: None,
				};
				self.connections.push((id, end));
			}
			Err(AcceptError::Refused(_)) => {
				assert!(corrupt || !matching, "it refused the right encryption");
				self.world.seen.refused += 1;
			}
			Err(AcceptError::Expired) => {
				assert!(!at_once, "a new caller expired");
				self.world.seen.expired += 1;
			}
		}
	}

	fn deliver(&mut self, Datagram { from, to, bytes }: &Datagram) {
		let now = self.world.now;
		let received = Received::new(*from, Some(to.ip()), &bytes[..]);
		if *to != SocketAddr::from(LISTENER) {
			if let Some(caller) = self.callers.get_mut(&to.port()) {
				caller.connection.handle(now, received);
			}
			return;
		}
		match self.listener.handle(now, received) {
			Some(ListenerEvent::Incoming(incoming)) => {
				assert_eq!(incoming.remote(), *from);
				let answer = self.answers.get(usize::from(from.port())).copied();
				self.answer(incoming, answer.unwrap_or(Answer::Later), true);
			}
			Some(ListenerEvent::Connection(id, received)) => {
				let end = self.connections.iter_mut().find(|(end, _)| *end == id);
				let (_, end) = end.expect("a connection the driver has yet to remove");
				assert_eq!(end.remote, *from);
				end.connection.handle(now, received);
			}
			None => {}
		}
	}

	/// Drive everyone, as their drivers do after any input.
	fn turn(&mut self) {
		let now = self.world.now;
		self.world.wake = None;
		for end in self.callers.values_mut() {
			end.drive(&mut self.world);
		}
		self.connections.retain_mut(|(id, end)| {
			end.drive(&mut self.world);
			if end.closed.is_some() {
				self.listener.remove(*id);
			}
			end.closed.is_none()
		});
		self.listener.handle_timeout(now);
		let mut buf = Vec::new();
		while let Some(transmit) = self.listener.poll_transmit(&mut buf) {
			assert_eq!((transmit.local, transmit.segment_size), (Some(LISTENER.0.into()), None));
			self.world.carry(LISTENER.into(), transmit.remote, buf.clone());
		}
		self.listener.assert_bounded();
		self.world.wake(self.listener.poll_timeout());
	}

	/// Carry datagrams and fire timers for `time`.
	fn wait(&mut self, time: Duration) {
		let until = self.world.now.saturating_add(time);
		for step in 0.. {
			assert!(step < 200_000, "the session spins at {:?}", self.world.now);
			let arrival = self.world.flight.front().map(|(at, _)| *at);
			let next = arrival.into_iter().chain(self.world.wake).min();
			let Some(next) = next.filter(|next| *next <= until) else {
				break;
			};
			self.world.now = self.world.now.max(next);
			if arrival.is_some_and(|at| at <= self.world.now) {
				let (_, datagram) = self.world.flight.pop_front().expect("in flight");
				self.deliver(&datagram);
				self.heard.push(datagram);
			}
			self.turn();
		}
		self.world.now = until;
	}

	/// The ends of the connections at a port.
	fn ends(&mut self, side: Side) -> (&mut World, impl Iterator<Item = &mut End>) {
		let connections = self.connections.iter_mut().map(|(_, end)| end);
		let ends = self.callers.values_mut().chain(connections);
		let ends = ends.filter(move |end| (end.caller, end.port) == (side.caller, side.port));
		(&mut self.world, ends)
	}

	fn apply(&mut self, op: Op) {
		match op {
			Op::Dial {
				port,
				encryption,
				answer,
			} => {
				self.answers[usize::from(port)] = answer;
				self.dial(port, encryption);
			}
			Op::Answer(index, answer) => {
				if !self.waiting.is_empty() {
					let incoming = self.waiting.swap_remove(index % self.waiting.len());
					self.answer(incoming, answer, false);
				}
			}
			Op::Send { side, words, count } => {
				let (world, ends) = self.ends(side);
				for end in ends {
					(0..count).for_each(|_| end.send(world, words));
				}
			}
			Op::End(side, how) => {
				let (world, ends) = self.ends(side);
				ends.for_each(|end| end.end(world.now, how));
			}
			Op::Read { callers, reading } => self.world.reading[usize::from(callers)] = reading,
			Op::Budget(budget) => self.world.budget = budget,
			Op::Cut(cut) => self.world.cut = cut,
			Op::Replay { index, from, flip } => {
				if self.heard.is_empty() {
					return;
				}
				let mut datagram = self.heard[index % self.heard.len()].clone();
				if let Some(port) = from {
					datagram.from = (HOST, port).into();
				}
				if self.world.session.corrupt {
					let at = flip % datagram.bytes.len();
					datagram.bytes[at] ^= 0x55;
				}
				self.deliver(&datagram);
			}
		}
		self.turn();
	}

	/// Run every step, then close every connection and wait until the listener forgets them.
	fn finish(mut self) -> Seen {
		for (gap, op) in std::mem::take(&mut self.world.session.ops) {
			self.wait(gap);
			self.apply(op);
		}
		self.world.reading = [true; 2];
		self.world.budget = u64::MAX;
		if self.world.session.clean {
			self.wait(Duration::from_secs(10));
			for word in self.world.media.keys() {
				let mut live = self
					.callers
					.values()
					.filter(|end| end.connected && end.closed.is_none());
				assert!(
					live.all(|end| word >> 17 != u32::from(end.call)),
					"a payload never arrived"
				);
			}
		}
		let now = self.world.now;
		let connections = self.connections.iter_mut().map(|(_, end)| end);
		for end in self.callers.values_mut().chain(connections) {
			end.end(now, How::Close);
		}
		self.turn();
		self.wait(Duration::from_secs(200));
		assert!(self.callers.values().all(|end| end.closed.is_some()));
		assert!(self.connections.is_empty());
		assert_eq!(self.listener.poll_timeout(), None, "the listener remembers someone");
		self.world.seen
	}
}

fn config(session: &Session) -> Config {
	let config = Config::default().with_latency(session.latency).unwrap();
	let config = config.with_idle_timeout(session.idle_timeout).unwrap();
	// So a short session changes its keys several times.
	config.with_key_refresh(16, 4)
}

proptest! {
	#![proptest_config(ProptestConfig::with_cases(192))]

	#[test]
	fn sessions_keep_their_media_and_end_once(session in session()) {
		Run::new(session).finish();
	}
}

/// The generated sessions reach what they are meant to check.
#[test]
fn sessions_cover_the_protocol() {
	let mut runner = TestRunner::deterministic();
	let mut total = [0; 8];
	let mut reasons = Vec::new();
	for _ in 0..100 {
		let seen = Run::new(session().new_tree(&mut runner).unwrap().current()).finish();
		let counts = [
			seen.opened,
			seen.refused,
			seen.expired,
			seen.restarted,
			seen.received[0],
			seen.received[1],
			seen.joined,
			seen.repaired,
		];
		for (total, count) in total.iter_mut().zip(counts) {
			*total += count;
		}
		reasons.extend(seen.reasons);
	}
	assert!(total.iter().all(|count| *count > 0), "{total:?}");
	for reason in [
		Reason::Local,
		Reason::Aborted,
		Reason::Socket,
		Reason::Shutdown,
		Reason::PeerIdle,
		Reason::Timeout,
		Reason::Refused(REJECTED),
	] {
		assert!(reasons.contains(&reason), "no connection ended with {reason:?}");
	}
}
