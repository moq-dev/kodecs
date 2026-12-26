//! What a driver pays for one connection: sending and receiving a live stream, repairing loss, and
//! waking with nothing to do, and for a listener to find whose datagram it has, in virtual time.
//!
//! A session runs once against a real peer over a simulated network, recording what one end was
//! given and when. The benchmark replays that to a fresh end, so only its own work is measured.
//!
//! Run with `cargo bench -p kodecs-srt --bench connection`.

use std::{collections::VecDeque, fmt, hint::black_box, net::SocketAddr, time::Duration};

use bytes::Bytes;
use kodecs_srt::{
	Config, Connection, Dial, Encryption, Event, Instant, KeySize, Listener, ListenerEvent, MediaDirection, Received,
};
use rand::{Rng, RngExt, SeedableRng, rngs::StdRng};
use swole::bench;

const CALLER: ([u8; 4], u16) = ([192, 0, 2, 1], 5000);
const LISTENER: ([u8; 4], u16) = ([192, 0, 2, 2], 6000);
/// Seven MPEG-TS packets, 4 ms apart: a 2.6 Mbps stream.
const PAYLOAD: usize = 1_316;
const PERIOD: Duration = Duration::from_millis(4);
const ONE_WAY: Duration = Duration::from_millis(25);
const LATENCY: Duration = Duration::from_millis(200);
/// How many payloads the measured part of a session sends, and how many go before it.
const MEASURED: u32 = 240;
const WARM_UP: u32 = 120;

/// One session, named `<cipher>/<payloads a turn>/loss_<percent>`.
#[derive(Clone, Copy)]
struct Case {
	encrypted: bool,
	/// How many payloads the application sends at a time.
	burst: u32,
	loss: u32,
}

impl fmt::Display for Case {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		let cipher = if self.encrypted { "aes_128" } else { "plain" };
		write!(f, "{cipher}/{}/loss_{}", self.burst, self.loss)
	}
}

fn streams() -> Vec<Case> {
	let bursts = |encrypted| {
		[1, 8].map(|burst| Case {
			encrypted,
			burst,
			loss: 0,
		})
	};
	[false, true].into_iter().flat_map(bursts).collect()
}

fn losses() -> Vec<Case> {
	let case = |loss| Case {
		encrypted: false,
		burst: 1,
		loss,
	};
	[1, 5].map(case).to_vec()
}

/// One end of a connection as its driver runs it, with the buffer it sends from.
struct End {
	connection: Connection,
	buf: Vec<u8>,
}

#[derive(Clone)]
enum Given {
	Datagram(Bytes),
	Payloads(Vec<Bytes>),
}

impl End {
	/// Take what the driver was given, then do everything due and return when to wake. `sent` gets
	/// each datagram.
	fn turn(
		&mut self,
		now: Instant,
		given: Option<Given>,
		remote: ([u8; 4], u16),
		mut sent: impl FnMut(&[u8]),
	) -> Instant {
		let Self { connection, buf } = self;
		match given {
			Some(Given::Datagram(datagram)) => {
				connection.handle(now, Received::new(remote.into(), None, datagram));
			}
			Some(Given::Payloads(payloads)) => {
				for payload in payloads {
					connection.send(now, now, payload).unwrap();
				}
			}
			None => {}
		}
		connection.handle_timeout(now);
		while let Some(transmit) = connection.poll_transmit(now, u64::MAX, 8, buf) {
			for datagram in buf.chunks(transmit.segment_size.unwrap_or(buf.len())) {
				sent(datagram);
			}
		}
		while let Some(released) = connection.poll_recv(now) {
			black_box(released);
		}
		assert_eq!(connection.poll_event(), None);
		connection.poll_timeout().expect("open")
	}
}

fn seed(rng: &mut StdRng) -> [u8; 32] {
	let mut seed = [0; 32];
	rng.fill_bytes(&mut seed);
	seed
}

/// Both ends of an open connection, and the time.
fn open(case: Case, sends: bool, latency: Duration) -> (End, End, Instant) {
	let encryption = |sends| {
		case.encrypted.then(|| Encryption {
			direction: if sends {
				MediaDirection::Send
			} else {
				MediaDirection::Receive
			},
			key_size: KeySize::AES128,
			passphrase: "a benchmark passphrase".to_string().try_into().unwrap(),
		})
	};
	let config = Config::default()
		.with_latency(latency)
		.and_then(|config| config.with_peer_latency(latency))
		.unwrap();
	let mut rng = StdRng::seed_from_u64(1);
	let mut now = Instant::ZERO;
	let mut listener = Listener::new(now, &config, seed(&mut rng));
	let dial = Dial {
		remote: LISTENER.into(),
		local: Some(CALLER.0.into()),
		stream_id: None,
		encryption: encryption(sends),
	};
	let mut call = Connection::dial(now, dial, &config, seed(&mut rng));
	let mut peer = None;
	let mut buf = Vec::new();
	while !matches!(call.poll_event(), Some(Event::Connected(_))) {
		let _ = call.poll_transmit(now, 0, 1, &mut buf).expect("a handshake packet");
		now = now.saturating_add(ONE_WAY);
		if let Some(event) = listener.handle(now, Received::new(CALLER.into(), None, &buf[..])) {
			let ListenerEvent::Incoming(incoming) = event else {
				panic!("unexpected {event:?}");
			};
			let (_, mut accepted) = listener.accept(now, incoming, encryption(!sends)).unwrap();
			assert!(matches!(accepted.poll_event(), Some(Event::Connected(_))));
			let _ = accepted.poll_transmit(now, 0, 1, &mut buf).expect("a response");
			peer = Some(accepted);
		} else {
			let _ = listener.poll_transmit(&mut buf).expect("an answer");
		}
		now = now.saturating_add(ONE_WAY);
		call.handle(now, Received::new(LISTENER.into(), None, &buf[..]));
	}
	let end = |connection| End {
		connection,
		buf: Vec::new(),
	};
	(end(call), end(peer.expect("the listener opened")), now)
}

/// The first of `queue` if it comes at `now`.
fn due(queue: &mut VecDeque<(Instant, Given)>, now: Instant) -> Option<(Instant, Given)> {
	match queue.front() {
		Some((at, _)) if *at == now => queue.pop_front(),
		_ => None,
	}
}

/// One end, what it will be given, and when.
struct Session {
	end: End,
	wake: Instant,
	given: VecDeque<(Instant, Given)>,
	until: Instant,
}

impl Session {
	/// Run a stream one way between two ends, then a fresh first end through its warm-up.
	fn new(case: Case, sends: bool) -> Self {
		let (mut end, mut peer, start) = open(case, sends, LATENCY);
		let after = |payloads| start.saturating_add(PERIOD * payloads);
		let (warm, until) = (after(WARM_UP), after(WARM_UP + MEASURED));
		let frames = (0..WARM_UP + MEASURED).step_by(case.burst as usize).map(|index| {
			let payloads = vec![Bytes::from(vec![index as u8; PAYLOAD]); case.burst as usize];
			(after(index), Given::Payloads(payloads))
		});

		// What each side is given next: its application's payloads, and the other's datagrams.
		let mut frames: VecDeque<_> = frames.collect();
		let (mut to_end, mut to_peer) = (VecDeque::new(), VecDeque::new());
		let (mut end_wake, mut peer_wake) = (start, start);
		let mut rng = StdRng::seed_from_u64(2);
		let mut record = VecDeque::new();
		loop {
			let next = |queue: &VecDeque<(Instant, Given)>| queue.front().map(|(at, _)| *at);
			let frame = next(&frames);
			let (end_frame, peer_frame) = if sends { (frame, None) } else { (None, frame) };
			let end_next = [end_frame, next(&to_end), Some(end_wake)]
				.into_iter()
				.flatten()
				.min()
				.unwrap();
			let peer_next = [peer_frame, next(&to_peer), Some(peer_wake)]
				.into_iter()
				.flatten()
				.min()
				.unwrap();
			let now = end_next.min(peer_next);
			if now >= until {
				break;
			}
			let mut carry = |to: &mut VecDeque<_>, datagram: &[u8]| {
				if !rng.random_ratio(case.loss, 100) {
					let at = now.saturating_add(ONE_WAY);
					to.push_back((at, Given::Datagram(Bytes::copy_from_slice(datagram))));
				}
			};
			let mut take = |queue: &mut VecDeque<_>, frame: Option<Instant>| {
				if frame == Some(now) {
					frames.pop_front()
				} else {
					due(queue, now)
				}
			};
			if end_next == now {
				let given = take(&mut to_end, end_frame);
				record.extend(given.clone());
				let given = given.map(|(_, given)| given);
				end_wake = end.turn(now, given, LISTENER, |datagram| carry(&mut to_peer, datagram));
			} else {
				let given = take(&mut to_peer, peer_frame).map(|(_, given)| given);
				peer_wake = peer.turn(now, given, CALLER, |datagram| carry(&mut to_end, datagram));
			}
		}

		let mut session = Self {
			end: open(case, sends, LATENCY).0,
			wake: start,
			given: record,
			until: warm,
		};
		session.run();
		session.until = until;
		session
	}

	/// Run the end until `until`, returning how many datagrams it sent.
	fn run(&mut self) -> usize {
		let mut count = 0;
		loop {
			let next = self.given.front().map_or(self.wake, |(at, _)| self.wake.min(*at));
			if next >= self.until {
				return count;
			}
			let given = due(&mut self.given, next).map(|(_, given)| given);
			self.wake = self.end.turn(next, given, LISTENER, |datagram| {
				black_box(datagram);
				count += 1;
			});
		}
	}
}

fn sender(case: Case) -> Session {
	Session::new(case, true)
}

fn receiver(case: Case) -> Session {
	Session::new(case, false)
}

/// The sender's end of a stream, with the peer's acknowledgements.
#[bench(args = streams(), setup = sender, items = |_| MEASURED)]
fn srt_send(mut session: Session) -> (usize, Session) {
	(session.run(), session)
}

/// The receiver's end.
#[bench(args = streams(), setup = receiver, items = |_| MEASURED)]
fn srt_receive(mut session: Session) -> (usize, Session) {
	(session.run(), session)
}

/// The sender's end when datagrams are lost both ways.
#[bench(args = losses(), setup = sender, items = |_| MEASURED)]
fn srt_send_lossy(mut session: Session) -> (usize, Session) {
	(session.run(), session)
}

/// The receiver's end when datagrams are lost both ways.
#[bench(args = losses(), setup = receiver, items = |_| MEASURED)]
fn srt_receive_lossy(mut session: Session) -> (usize, Session) {
	(session.run(), session)
}

/// Packets sent and not yet acknowledged, named `in_flight_<count>`.
#[derive(Clone, Copy)]
struct InFlight {
	count: usize,
}

impl fmt::Display for InFlight {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		write!(f, "in_flight_{}", self.count)
	}
}

fn windows() -> Vec<InFlight> {
	[16, 256, 4_096].map(|count| InFlight { count }).to_vec()
}

fn in_flight(case: InFlight) -> (End, Instant) {
	let session = Case {
		encrypted: false,
		burst: 1,
		loss: 0,
	};
	// Long enough that nothing is too late to send.
	let latency = Duration::from_secs(60);
	let (mut end, _, mut now) = open(session, true, latency);
	let payloads = vec![Bytes::from_static(&[7; PAYLOAD]); case.count];
	let mut sent = 0;
	// Follow the pacer through the whole window. Even 4096 payloads at
	// 10 µs each fit within the handshake RTT, before the first timeout.
	let mut given = Some(Given::Payloads(payloads));
	while sent < case.count {
		let before = sent;
		let wake = end.turn(now, given.take(), LISTENER, |datagram| {
			sent += usize::from(datagram[0] & 0x80 == 0);
		});
		assert!(sent > before && wake > now);
		if sent < case.count {
			now = wake;
		}
	}
	assert_eq!(sent, case.count);
	assert_eq!(end.connection.stats(now).tx_retransmit_data, 0);
	let now = now.saturating_add(Duration::from_micros(1));
	let mut idle = true;
	let wake = end.turn(now, None, LISTENER, |_| idle = false);
	assert!(idle && wake > now, "something was due");
	(end, now)
}

/// A wake with nothing due.
#[bench(args = windows(), setup = in_flight, items = |_| 1)]
fn srt_idle_turn((end, now): &mut (End, Instant)) -> Instant {
	end.turn(*now, None, LISTENER, |_| {})
}

/// The callers a listener holds connections to, named `callers_<count>`.
#[derive(Clone, Copy)]
struct Callers {
	count: u16,
}

impl fmt::Display for Callers {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		write!(f, "callers_{}", self.count)
	}
}

fn crowds() -> Vec<Callers> {
	[1, 1_024].map(|count| Callers { count }).to_vec()
}

/// Pass a caller's datagram to `listener`, accepting every caller, and return whether it is for a
/// connection. `reply` gets the datagram that answers it, if one does.
fn take(listener: &mut Listener, now: Instant, from: SocketAddr, datagram: Bytes, reply: &mut Vec<u8>) -> bool {
	match listener.handle(now, Received::new(from, None, datagram)) {
		Some(ListenerEvent::Incoming(incoming)) => {
			let (_, mut connection) = listener.accept(now, incoming, None).unwrap();
			let _ = connection.poll_transmit(now, 0, 1, reply).expect("a response");
			false
		}
		Some(event) => {
			black_box(event);
			true
		}
		None => {
			let _ = listener.poll_transmit(reply).expect("an answer");
			false
		}
	}
}

/// A listener with `case.count` open connections, and [`MEASURED`] media datagrams from their callers
/// in turn.
fn crowd(case: Callers) -> (Listener, Vec<(SocketAddr, Bytes)>, Instant) {
	let mut rng = StdRng::seed_from_u64(1);
	let now = Instant::ZERO;
	let mut listener = Listener::new(now, &Config::default(), seed(&mut rng));
	let later = now.saturating_add(Duration::from_millis(10));
	let mut media = Vec::new();
	for port in 0..case.count {
		let from = SocketAddr::from((CALLER.0, port + 1));
		let dial = Dial {
			remote: LISTENER.into(),
			local: None,
			stream_id: None,
			encryption: None,
		};
		let mut caller = Connection::dial(now, dial, &Config::default(), seed(&mut rng));
		let mut buf = Vec::new();
		while !matches!(caller.poll_event(), Some(Event::Connected(_))) {
			let _ = caller.poll_transmit(now, 0, 1, &mut buf).expect("a handshake packet");
			let mut reply = Vec::new();
			assert!(!take(
				&mut listener,
				now,
				from,
				Bytes::copy_from_slice(&buf),
				&mut reply
			));
			caller.handle(now, Received::new(LISTENER.into(), None, &reply[..]));
		}
		caller.send(now, now, Bytes::from_static(&[7; PAYLOAD])).unwrap();
		caller.handle_timeout(later);
		let _ = caller.poll_transmit(later, 0, 1, &mut buf).expect("media");
		assert_eq!(buf[0] & 0x80, 0, "media");
		media.push((from, Bytes::from(buf)));
	}
	let media = media.iter().cycle().take(MEASURED as usize).cloned().collect();
	(listener, media, later)
}

/// Finding the connection each caller's media is for.
#[bench(args = crowds(), setup = crowd, items = |_| MEASURED)]
fn srt_route((listener, media, now): &mut (Listener, Vec<(SocketAddr, Bytes)>, Instant)) {
	let mut reply = Vec::new();
	for (from, datagram) in media {
		assert!(take(listener, *now, *from, datagram.clone(), &mut reply));
	}
}

fn main() {
	swole::main();
}
