use crate::assert_matches;
use proptest::{prelude::*, sample::Index};

use super::*;
use crate::{
	access::CoreRejectReason,
	api::{HandshakeVsInfo, HsV5Info, SocketType, SrtHandshake, Unsupported},
	connection::{Dial, Event, Reason},
	options::{MediaDirection, PacketCount, PacketSize, Passphrase},
	support::*,
	tests::peer::{CALLER, LISTENER, parse, seed_from_u64, transmit},
};

thread_local! {
	/// How many callers' deadlines this thread's listeners looked at.
	pub(super) static VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

const START: Instant = Instant::from_elapsed(Duration::from_secs(1));

fn at(millis: u64) -> Instant {
	START.saturating_add(Duration::from_millis(millis))
}

fn listener() -> Listener {
	Listener::new(START, &Config::default(), seed_from_u64(1))
}

fn encryption(passphrase: &str, key_size: KeySize, direction: MediaDirection) -> Encryption {
	Encryption {
		direction,
		key_size,
		passphrase: Passphrase::try_from(passphrase.to_string()).unwrap(),
	}
}

/// A caller of `listener`, over a network that loses nothing.
struct Call {
	connection: Connection,
	/// Its last datagram.
	sent: Vec<u8>,
}

impl Call {
	fn dial(encryption: Option<Encryption>) -> Self {
		let dial = Dial {
			remote: LISTENER.into(),
			local: None,
			stream_id: Some("live".parse().unwrap()),
			encryption,
		};
		Self {
			connection: Connection::dial(START, dial, &Config::default(), seed_from_u64(2)),
			sent: Vec::new(),
		}
	}

	/// Send `listener` what the caller has to, and take its answers, until it asks the driver or has
	/// nothing more to say.
	fn call(&mut self, listener: &mut Listener, now: Instant) -> Option<Incoming> {
		while let Some(datagram) = transmit(&mut self.connection, now) {
			self.sent = datagram;
			match self.repeat(listener, now) {
				Some(ListenerEvent::Incoming(incoming)) => return Some(incoming),
				Some(event) => panic!("unexpected {event:?}"),
				None => {}
			}
			let mut buf = Vec::new();
			while listener.poll_transmit(&mut buf).is_some() {
				self.hear(now, &buf);
			}
		}
		None
	}

	/// Send its last datagram again.
	fn repeat(&self, listener: &mut Listener, now: Instant) -> Option<ListenerEvent> {
		listener.handle(now, Received::new(CALLER.into(), None, &self.sent[..]))
	}

	fn hear(&mut self, now: Instant, datagram: &[u8]) {
		self.connection
			.handle(now, Received::new(LISTENER.into(), None, datagram));
	}
}

fn is_response(datagram: &[u8]) -> bool {
	matches!(
		parse(datagram).control_type(),
		Some(ControlTypes::Handshake(HandshakeControlInfo {
			shake_type: ShakeType::Conclusion,
			..
		}))
	)
}

#[test]
fn a_waiting_caller_is_handed_out_once_until_it_expires() {
	let mut listener = listener();
	let mut caller = Call::dial(None);
	let incoming = caller.call(&mut listener, START).expect("it asks");
	assert_eq!(incoming.remote(), CALLER.into());
	assert_eq!(incoming.stream_id(), Some("live"));
	// However often it asks, which must not keep a caller nobody will answer.
	for tenths in 1..50 {
		assert!(caller.repeat(&mut listener, at(100 * tenths)).is_none());
	}
	assert_eq!(listener.poll_timeout(), Some(at(5_000)));
	listener.handle_timeout(at(5_000));
	assert_eq!(listener.poll_timeout(), None);
	assert_eq!(
		listener.accept(at(5_000), incoming, None).unwrap_err(),
		AcceptError::Expired
	);
	let Some(ListenerEvent::Incoming(incoming)) = caller.repeat(&mut listener, at(5_000)) else {
		panic!("a caller still asking gets another");
	};
	listener.accept(at(5_000), incoming, None).unwrap();
}

#[test]
fn an_answer_outlives_the_caller_it_was_for() {
	let mut listener = listener();
	let mut caller = Call::dial(None);
	let first = caller.call(&mut listener, START).unwrap();
	let Some(ListenerEvent::Incoming(second)) = caller.repeat(&mut listener, at(5_000)) else {
		panic!("the first expired");
	};
	// None of the late answers reaches the second.
	listener.reject(first, RejectReason::User(4_000));
	assert!(listener.poll_transmit(&mut Vec::new()).is_none());
	listener.accept(at(5_000), second, None).unwrap();
}

#[test]
fn an_ignored_caller_asks_again() {
	let mut listener = listener();
	let mut caller = Call::dial(None);
	let incoming = caller.call(&mut listener, START).unwrap();
	listener.ignore(incoming);
	assert_eq!(listener.poll_timeout(), None);
	assert!(matches!(
		caller.repeat(&mut listener, START),
		Some(ListenerEvent::Incoming(_))
	));
}

/// Whatever the driver does between accepting and sending, the caller hears it is connected first,
/// stamped as it leaves: libsrt reads our clock from that stamp.
#[test]
fn a_connection_answers_before_anything_else() {
	let mut listener = listener();
	let mut caller = Call::dial(None);
	let incoming = caller.call(&mut listener, START).unwrap();
	let (id, mut connection) = listener.accept(START, incoming, None).unwrap();
	assert!(matches!(connection.poll_event(), Some(Event::Connected(_))));
	connection
		.send(START, START, bytes::Bytes::from_static(b"media"))
		.unwrap();
	connection.handle_timeout(at(20));
	let Some(ListenerEvent::Connection(to, received)) = caller.repeat(&mut listener, at(20)) else {
		panic!("the caller asks its connection now");
	};
	assert_eq!(to, id);
	connection.handle(at(20), received);

	let response = transmit(&mut connection, at(30)).unwrap();
	assert!(is_response(&response));
	let Packet::Control(control) = parse(&response) else {
		panic!()
	};
	// The connection's clock starts half a 100 ms round trip before the caller asked.
	assert_eq!(control.timestamp, TimeStamp::from_micros(80_000));
	let media = transmit(&mut connection, at(30)).unwrap();
	assert!(matches!(parse(&media), Packet::Data(_)));
	assert_eq!(transmit(&mut connection, at(30)), None, "one response answers both");

	caller.hear(at(30), &response);
	assert!(matches!(caller.connection.poll_event(), Some(Event::Connected(_))));
	// A caller that missed it asks again.
	let Some(ListenerEvent::Connection(_, received)) = caller.repeat(&mut listener, at(40)) else {
		panic!("the caller asks its connection");
	};
	connection.handle(at(40), received);
	assert_eq!(transmit(&mut connection, at(40)), None, "inside the retry period");
	// A retry 100 ms from the request still gets through despite the acceptance delay.
	let Some(ListenerEvent::Connection(_, received)) = caller.repeat(&mut listener, at(100)) else {
		panic!("the caller retries");
	};
	connection.handle(at(100), received);
	assert!(is_response(&transmit(&mut connection, at(100)).unwrap()));
}

/// A caller waiting for its response would take a SHUTDOWN for nothing, and one after its response
/// for the end of a connection it had.
#[test]
fn a_connection_aborted_at_once_refuses_its_caller() {
	use MediaDirection::*;
	let keys = |direction| encryption("a passphrase", KeySize::AES128, direction);
	for encrypted in [None, Some((Send, Receive)), Some((Receive, Send))] {
		let mut listener = listener();
		let mut caller = Call::dial(encrypted.map(|(theirs, _)| keys(theirs)));
		let incoming = caller.call(&mut listener, START).unwrap();
		let ours = encrypted.map(|(_, ours)| keys(ours));
		let (id, mut connection) = listener.accept(START, incoming, ours).unwrap();
		assert!(matches!(connection.poll_event(), Some(Event::Connected(_))));
		if encrypted.is_none_or(|(_, ours)| ours == Send) {
			connection
				.send(START, START, bytes::Bytes::from_static(b"dropped"))
				.unwrap();
			connection.handle_timeout(at(20));
		}
		connection.abort(at(20));
		assert_eq!(connection.poll_event(), None, "the refusal has yet to leave");

		let refusal = transmit(&mut connection, at(20)).unwrap();
		let reason: RejectReason = CoreRejectReason::Close.into();
		let Some(ControlTypes::Handshake(shake)) = parse(&refusal).control_type() else {
			panic!("not a handshake: {refusal:?}");
		};
		assert_eq!(shake.shake_type, ShakeType::Rejection(reason.into()));
		assert_eq!(
			shake.info,
			HandshakeVsInfo::V5(HsV5Info::default()),
			"it carries no keys"
		);
		assert_eq!(transmit(&mut connection, at(20)), None, "nothing follows it");
		assert_eq!(connection.poll_event(), Some(Event::Closed(Reason::Aborted)));
		assert_eq!(connection.stats(at(20)).tx_all_packets, 1);

		caller.hear(at(20), &refusal);
		assert_eq!(
			caller.connection.poll_event(),
			Some(Event::Closed(Reason::Refused(reason))),
			"it never connects"
		);
		// The listener only knows that it accepted the caller.
		listener.remove(id);
		let stats = listener.stats();
		assert_eq!((stats.cx_opened, stats.cx_dropped, stats.cx_rejected), (1, 1, 0));
	}
}

#[test]
fn a_connection_whose_socket_is_lost_answers_nobody() {
	let mut listener = listener();
	let incoming = Call::dial(None).call(&mut listener, START).unwrap();
	let (_, mut connection) = listener.accept(START, incoming, None).unwrap();
	connection.disconnect(START);
	assert_eq!(transmit(&mut connection, START), None);
}

#[test]
fn encryption_that_does_not_match_refuses_the_caller() {
	use KeySize::*;
	let ours = |passphrase, size| Some(encryption(passphrase, size, MediaDirection::Receive));
	let theirs = |size| Some(encryption("a passphrase", size, MediaDirection::Send));
	let unsecure = Err(CoreRejectReason::Unsecure);
	for (caller, key_size, accept, expected) in [
		(None, None, None, Ok(())),
		(None, None, ours("a passphrase", Unspecified), unsecure),
		(theirs(AES128), Some(AES128), None, unsecure),
		(theirs(AES128), Some(AES128), ours("a passphrase", Unspecified), Ok(())),
		(theirs(AES192), Some(AES192), ours("a passphrase", AES256), unsecure),
		(theirs(AES256), Some(AES256), ours("a passphrase", AES256), Ok(())),
		(
			theirs(AES128),
			Some(AES128),
			ours("another passphrase", AES128),
			Err(CoreRejectReason::BadSecret),
		),
	] {
		let mut listener = listener();
		let mut caller = Call::dial(caller);
		let incoming = caller.call(&mut listener, START).unwrap();
		assert_eq!(incoming.key_size(), key_size);
		let accepted = listener.accept(START, incoming, accept);
		let Err(reason) = expected else {
			let (_, mut connection) = accepted.unwrap();
			caller.hear(START, &transmit(&mut connection, START).unwrap());
			assert!(matches!(caller.connection.poll_event(), Some(Event::Connected(_))));
			continue;
		};
		let reason = RejectReason::Core(reason);
		assert_eq!(accepted.unwrap_err(), AcceptError::Refused(reason));
		// The caller hears why, again if it missed it.
		for _ in 0..2 {
			let mut buf = Vec::new();
			assert!(listener.poll_transmit(&mut buf).is_some());
			assert!(caller.repeat(&mut listener, START).is_none());
			caller.hear(START, &buf);
		}
		assert_eq!(
			caller.connection.poll_event(),
			Some(Event::Closed(Reason::Refused(reason)))
		);
	}
}

#[test]
fn a_removed_connection_hears_nothing_more() {
	let mut listener = listener();
	let mut caller = Call::dial(None);
	let incoming = caller.call(&mut listener, START).unwrap();
	let (id, mut connection) = listener.accept(START, incoming, None).unwrap();
	caller.hear(START, &transmit(&mut connection, START).unwrap());
	let conclusion = caller.sent.clone();
	caller.connection.abort(START);
	caller.sent = transmit(&mut caller.connection, START).unwrap();
	assert!(matches!(
		caller.repeat(&mut listener, START),
		Some(ListenerEvent::Connection(to, _)) if to == id
	));
	listener.remove(id);
	let before = listener.stats().rx_unsolicited;
	assert!(caller.repeat(&mut listener, START).is_none());
	// Nor does a late copy of its handshake open it again.
	caller.sent = conclusion;
	assert!(caller.repeat(&mut listener, START).is_none());
	assert_eq!(listener.stats().rx_unsolicited, before + 2);
	assert!(listener.poll_transmit(&mut Vec::new()).is_none());
}

/// Strangers cause answers, so a driver that never sends them keeps only so many.
#[test]
fn unsent_answers_stay_bounded() {
	let mut listener = listener();
	let caller = &mut Call::dial(None).connection;
	let induction = transmit(caller, START).unwrap();
	for port in 0..2 * REPLIES as u16 {
		let received = Received::new((CALLER.0, port).into(), None, &induction[..]);
		assert!(listener.handle(START, received).is_none());
	}
	assert_eq!(listener.poll_timeout(), Some(START), "they wait to be sent");
	assert_eq!(listener.stats().tx_packets, REPLIES as u64);
	let mut buf = Vec::new();
	let sent = std::iter::from_fn(|| listener.poll_transmit(&mut buf));
	assert!(sent.map(|transmit| transmit.remote.port()).eq(0..REPLIES as u16));
	assert_eq!(listener.poll_timeout(), None);
}

#[test]
fn answers_leave_from_the_address_the_caller_reached() {
	let [first, second]: [IpAddr; 2] = ["192.0.2.1", "192.0.2.2"].map(|ip| ip.parse().unwrap());
	let mut listener = listener();
	let mut caller = Call::dial(None);
	let mut buf = Vec::new();
	let induction = transmit(&mut caller.connection, START).unwrap();
	let received = Received::new(CALLER.into(), Some(first), &induction[..]);
	assert!(listener.handle(START, received).is_none());
	assert_eq!(listener.poll_transmit(&mut buf).unwrap().local, Some(first));
	caller.hear(START, &buf);
	let conclusion = transmit(&mut caller.connection, START).unwrap();
	let received = Received::new(CALLER.into(), Some(second), &conclusion[..]);
	let Some(ListenerEvent::Incoming(incoming)) = listener.handle(START, received) else {
		panic!("it asks");
	};
	let (_, mut connection) = listener.accept(START, incoming, None).unwrap();
	let sent = connection.poll_transmit(START, 0, 1, &mut buf).unwrap();
	assert_eq!((sent.remote, sent.local), (CALLER.into(), Some(second)));
}

#[test]
fn malformed_datagrams_are_counted() {
	let mut listener = listener();
	assert!(
		listener
			.handle(START, Received::new(CALLER.into(), None, &b"junk"[..]))
			.is_none()
	);
	assert_eq!(listener.stats().rx_parse_errors, 1);
}

#[test]
fn a_clock_that_steps_back_stands_still() {
	let mut listener = listener();
	let mut caller = Call::dial(None);
	listener.handle_timeout(at(4_000));
	let incoming = caller.call(&mut listener, START).unwrap();
	assert_eq!(listener.poll_timeout(), Some(at(9_000)));
	listener.accept(at(8_000), incoming, None).unwrap();
}

#[test]
fn saturated_deadlines_expire_every_address() {
	let end = Instant::from_elapsed(Duration::MAX);
	let now = end.saturating_sub(Duration::from_millis(1));
	let mut hands = Hands::new();
	hands.listener = Listener::new(now, &Config::default(), seed_from_u64(1));
	for remote in [CALLER.into(), LISTENER.into()] {
		let id = hands.dial(now, HAND, remote).0.unwrap();
		if remote == SocketAddr::from(CALLER) {
			let incoming = hands.waiting.remove(&id).unwrap();
			hands.listener.accept(now, incoming, None).unwrap();
		}
	}
	assert_eq!(hands.listener.poll_timeout(), Some(end));
	hands.listener.handle_timeout(end);
	assert_eq!(hands.listener.poll_timeout(), None);
	hands.listener.assert_bounded();
}

/// The caller a test plays by hand, packet by packet, from [`CALLER`].
const HAND: Caller = (SocketId(15), SeqNumber(12));

/// What a listener did with a packet.
#[derive(Debug, PartialEq)]
enum Did {
	/// It asked about the caller.
	Ask(ConnectionId),
	/// It passed the packet to a connection.
	Pass(ConnectionId),
	/// It refused the caller.
	Refuse(RejectReason),
	/// It answered with another handshake.
	Answer(HandshakeControlInfo),
	Nothing,
}

/// A listener whose callers a test plays packet by packet, and answers when it likes.
struct Hands {
	listener: Listener,
	/// The callers waiting for an answer.
	waiting: HashMap<ConnectionId, Incoming>,
}

impl Hands {
	fn new() -> Self {
		Self {
			listener: listener(),
			waiting: HashMap::new(),
		}
	}

	fn packet(&mut self, now: Instant, packet: Packet) -> Did {
		self.packet_from(now, packet, CALLER.into())
	}

	fn packet_from(&mut self, now: Instant, packet: Packet, remote: SocketAddr) -> Did {
		let received = Received {
			remote,
			local: None,
			packet: Ok(packet),
		};
		match self.listener.handle(now, received) {
			Some(ListenerEvent::Incoming(incoming)) => {
				let id = incoming.id;
				assert!(self.waiting.insert(id, incoming).is_none(), "asked twice about {id:?}");
				Did::Ask(id)
			}
			Some(ListenerEvent::Connection(id, _)) => Did::Pass(id),
			None => self.answer(),
		}
	}

	/// What the listener has to send.
	fn answer(&mut self) -> Did {
		let mut buf = Vec::new();
		if self.listener.poll_transmit(&mut buf).is_none() {
			return Did::Nothing;
		}
		let shake = handshake(parse(&buf));
		assert!(self.listener.poll_transmit(&mut buf).is_none(), "one answer at most");
		match shake.shake_type {
			ShakeType::Rejection(reason) => Did::Refuse(reason.try_into().unwrap()),
			_ => Did::Answer(shake),
		}
	}

	/// Send an induction from `caller` and return the cookie it is answered with.
	fn induce(&mut self, now: Instant, caller: Caller) -> i32 {
		self.induce_from(now, caller, CALLER.into())
	}

	fn induce_from(&mut self, now: Instant, caller: Caller, remote: SocketAddr) -> i32 {
		let Did::Answer(shake) = self.packet_from(now, induction(caller), remote) else {
			panic!("an induction is answered");
		};
		shake.syn_cookie
	}

	/// Shake hands as `caller`, and return its session, if it gets one, and its conclusion.
	fn dial(&mut self, now: Instant, caller: Caller, remote: SocketAddr) -> (Option<ConnectionId>, Packet) {
		self.dial_for(now, caller, remote, None)
	}

	/// [`dial`](Self::dial), asking for a feature the listener can't serve if `unsupported`.
	fn dial_for(
		&mut self,
		now: Instant,
		caller: Caller,
		remote: SocketAddr,
		unsupported: Option<Unsupported>,
	) -> (Option<ConnectionId>, Packet) {
		let mut shake = conclusion_info(caller, self.induce_from(now, caller, remote));
		if let HandshakeVsInfo::V5(info) = &mut shake.info {
			info.unsupported = unsupported;
		}
		let conclusion = handshake_packet(shake);
		let id = match self.packet_from(now, conclusion.clone(), remote) {
			Did::Ask(id) => Some(id),
			_ => None,
		};
		(id, conclusion)
	}

	fn accept(&mut self, now: Instant, id: ConnectionId) -> Result<Connection, AcceptError> {
		let incoming = self.waiting.remove(&id).expect("it waits");
		let (accepted, connection) = self.listener.accept(now, incoming, None)?;
		assert_eq!(accepted, id);
		Ok(connection)
	}

	fn reject(&mut self, id: ConnectionId) -> Did {
		let incoming = self.waiting.remove(&id).expect("it waits");
		self.listener.reject(incoming, RejectReason::User(4_000));
		self.answer()
	}

	/// When the driver wakes next, if it is `now`.
	fn wake(&self, now: Instant) -> Option<Instant> {
		self.listener.poll_timeout().map(|at| at.max(now))
	}
}

fn handshake(packet: Packet) -> HandshakeControlInfo {
	match packet.control_type() {
		Some(ControlTypes::Handshake(shake)) => shake,
		packet => panic!("expected a handshake, got {packet:?}"),
	}
}

fn handshake_packet(shake: HandshakeControlInfo) -> Packet {
	control(SocketId(0), ControlTypes::Handshake(shake))
}

fn control(dest_sockid: SocketId, control_type: ControlTypes) -> Packet {
	Packet::from(ControlPacket {
		timestamp: TimeStamp::from_micros(0),
		dest_sockid,
		control_type,
	})
}

fn induction_info(caller: Caller) -> HandshakeControlInfo {
	HandshakeControlInfo {
		init_seq_num: caller.1,
		max_segment_size: PacketSize(1316),
		max_flow_size: PacketCount(256_000),
		shake_type: ShakeType::Induction,
		socket_id: caller.0,
		syn_cookie: 0,
		peer_addr: localhost(),
		info: HandshakeVsInfo::V4(SocketType::Datagram),
	}
}

fn induction(caller: Caller) -> Packet {
	handshake_packet(induction_info(caller))
}

fn conclusion_info(caller: Caller, syn_cookie: i32) -> HandshakeControlInfo {
	HandshakeControlInfo {
		shake_type: ShakeType::Conclusion,
		syn_cookie,
		info: HandshakeVsInfo::V5(HsV5Info {
			ext_hs: Some(SrtControlPacket::HandshakeRequest(SrtHandshake {
				version: VERSION,
				flags: flags::SUPPORTED,
				send_latency: 1000,
				recv_latency: 2000,
			})),
			..Default::default()
		}),
		..induction_info(caller)
	}
}

fn conclusion(caller: Caller, syn_cookie: i32) -> Packet {
	handshake_packet(conclusion_info(caller, syn_cookie))
}

fn idle_timeout() -> Duration {
	listener().settings.peer_idle_timeout
}

/// How many sessions the listener holds.
fn live(listener: &Listener) -> usize {
	let callers = listener.callers.values().flat_map(|address| address.all());
	callers.filter(|caller| caller.stage != api::Stage::Retired).count()
}

/// When each caller the listener retired stops being remembered.
fn retired(listener: &Listener) -> Vec<Instant> {
	let callers = listener.callers.values().flat_map(|address| address.all());
	callers
		.filter(|caller| caller.stage == api::Stage::Retired)
		.map(|caller| Instant::from_nanos(caller.until))
		.collect()
}

#[test]
fn connect() {
	let mut hands = Hands::new();
	let cookie = hands.induce(START, HAND);
	assert!(hands.listener.callers.is_empty(), "an induction keeps no state");
	let Did::Ask(id) = hands.packet(START, conclusion(HAND, cookie)) else {
		panic!("the caller asks");
	};
	hands.accept(START, id).unwrap();
	assert_eq!(hands.packet(START, conclusion(HAND, cookie)), Did::Pass(id));
}

#[test]
fn reject() {
	let mut hands = Hands::new();
	let (id, conclusion) = hands.dial(START, HAND, CALLER.into());
	let refused = Did::Refuse(RejectReason::User(4_000));
	assert_eq!(hands.reject(id.unwrap()), refused);
	// The caller hears it again if it missed it.
	assert_eq!(hands.packet(START, conclusion), refused);
}

/// A conclusion opens a session only by echoing a cookie the listener minted for its
/// address, in its bucket or the one before.
#[test]
fn a_conclusion_needs_a_fresh_cookie() {
	let mut hands = Hands::new();
	let cookie = hands.induce(START, HAND);

	let forged = conclusion(HAND, cookie.wrapping_add(1));
	assert_eq!(hands.packet(START, forged), Did::Nothing);
	assert!(hands.listener.callers.is_empty());

	// Two buckets on, the cookie is stale.
	let mut stale = Hands::new();
	assert_eq!(stale.induce(START, HAND), cookie);
	let late = START.saturating_add(2 * COOKIE_BUCKET);
	assert_eq!(stale.packet(late, conclusion(HAND, cookie)), Did::Nothing);
	assert!(stale.listener.callers.is_empty());

	// One bucket on, it still counts.
	let late = START.saturating_add(COOKIE_BUCKET);
	assert_matches!(hands.packet(late, conclusion(HAND, cookie)), Did::Ask(_));
}

/// Packets from an address without a session that can't start one leave no state behind.
#[test]
fn unsolicited_packets_keep_no_state() {
	let mut hands = Hands::new();
	let keepalive = control(SocketId(6), ControlTypes::KeepAlive);
	assert_eq!(hands.packet(START, keepalive), Did::Nothing);
	assert!(hands.listener.callers.is_empty());
	let response = induction_response(
		&hands.listener.settings,
		hands.listener.socket_id,
		TimeStamp::MIN,
		induction_info(HAND),
		1,
	);
	assert_eq!(hands.packet(START, response), Did::Nothing);
	assert_eq!(hands.listener.stats().rx_unsolicited, 2);
}

/// The identity of a caller that restarted.
const RESTART: Caller = (SocketId(16), SeqNumber(40));

#[test]
fn a_restarted_caller_can_connect_before_the_previous_route_expires() {
	let now = START;
	let mut hands = Hands::new();
	let (old, first) = hands.dial(now, HAND, CALLER.into());
	let old = old.expect("first connection");
	let old_socket = hands.accept(now, old).unwrap().engine().settings().local_sockid;
	let (new, _) = hands.dial(now, RESTART, CALLER.into());
	let new = new.expect("new connection");
	assert_ne!(new, old);
	// A late copy of the first caller's conclusion reaches its own session, not the restart's.
	assert_eq!(hands.packet(now, first.clone()), Did::Pass(old));
	let new_socket = hands.accept(now, new).unwrap().engine().settings().local_sockid;
	assert_ne!(new_socket, hands.listener.socket_id);
	// Each caller's packets reach its own connection until the first one idles out.
	for (id, socket) in [(old, old_socket), (new, new_socket)] {
		assert_eq!(
			hands.packet(now, control(socket, ControlTypes::KeepAlive)),
			Did::Pass(id)
		);
	}

	// A third caller waits until the first one's session ends and its cookies expire, so the
	// address never holds more than two callers, and the first caller's late conclusion can't
	// open a session once its own ended.
	let third = |hands: &mut Hands, now| hands.dial(now, (SocketId(17), SeqNumber(80)), CALLER.into()).0;
	assert_eq!(third(&mut hands, now), None);
	let idle = now.saturating_add(idle_timeout());
	hands.listener.handle_timeout(idle);
	assert_eq!(retired(&hands.listener).len(), 2);
	assert_eq!(third(&mut hands, idle), None);
	assert_eq!(hands.packet(idle, first.clone()), Did::Nothing);
	hands.listener.assert_bounded();
	let later = now.saturating_add(2 * COOKIE_BUCKET);
	assert!(third(&mut hands, later).is_some());
	assert_eq!(hands.packet(later, first), Did::Nothing);
	hands.listener.assert_bounded();
}

/// Callers that conclude and are refused, each under a new identity from one address, cost that
/// address no more memory than [`CALLERS_PER_ADDRESS`], however many there are.
#[test]
fn refused_callers_from_one_address_stay_bounded() {
	let mut hands = Hands::new();
	let mut admitted = 0;
	for n in 0..100 {
		if let (Some(id), _) = hands.dial(START, (SocketId(100 + n), SeqNumber(n)), CALLER.into()) {
			admitted += 1;
			assert_matches!(hands.reject(id), Did::Refuse(_));
		}
		hands.listener.assert_bounded();
	}
	assert_eq!(admitted, CALLERS_PER_ADDRESS);
	assert_eq!(live(&hands.listener), CALLERS_PER_ADDRESS);
}

fn port(port: u16) -> SocketAddr {
	(CALLER.0, port).into()
}

/// However many callers are refused, the listener remembers the last `max_refused` and nobody
/// else goes without: callers waiting, opened, or retired since stay, and one whose refusal is
/// forgotten is asked about again.
#[test]
fn refusals_are_forgotten_oldest_first() {
	const LIMIT: usize = 4;
	let mut hands = Hands::new();
	hands.listener.max_refused = LIMIT;
	let mut now = START;
	let caller = (SocketId(2), SeqNumber(2));

	let retired = hands.dial(now, caller, port(1)).0.unwrap();
	hands.accept(now, retired).unwrap();
	now = now.saturating_add(idle_timeout());
	hands.listener.handle_timeout(now);
	let open = hands.dial(now, caller, port(2)).0.unwrap();
	hands.accept(now, open).unwrap();
	let waiting = hands.dial(now, caller, port(3)).0.unwrap();
	let keep = remembered(&hands.listener);
	assert_eq!(keep.len(), 3);

	let mut conclusions = Vec::new();
	for from in (1000..1100).map(port) {
		// Every third caller is refused before the driver is asked about it.
		let unsupported = (from.port() % 3 == 0).then_some(Unsupported::Filter);
		let (id, conclusion) = hands.dial_for(now, caller, from, unsupported);
		assert_eq!(id.is_none(), unsupported.is_some());
		if let Some(id) = id {
			hands.reject(id);
		}
		conclusions.push((conclusion, from));
		hands.listener.assert_bounded();
	}
	let mut everyone = remembered(&hands.listener);
	everyone.retain(|from, _| !keep.contains_key(from));
	let last: Vec<_> = conclusions[100 - LIMIT..].iter().map(|(_, from)| *from).collect();
	assert_eq!(everyone.into_keys().collect::<Vec<_>>(), last);
	for (from, callers) in &keep {
		assert_eq!(remembered(&hands.listener).get(from), Some(callers));
	}

	// The newest is refused again unasked. The oldest is asked about, and may be let in.
	let (newest, from) = conclusions[99].clone();
	assert_matches!(hands.packet_from(now, newest, from), Did::Refuse(_));
	let (oldest, from) = conclusions[0].clone();
	let Did::Ask(id) = hands.packet_from(now, oldest, from) else {
		panic!("asked again")
	};
	hands.accept(now, id).unwrap();
	hands.accept(now, waiting).unwrap();
	assert_eq!(hands.listener.stats().cx_opened, 4);
}

/// Callers left waiting, from however many addresses, fill only their own limit: the next is refused
/// and costs nothing, connections stay, and the application's answers make room again.
#[test]
fn a_flood_of_waiting_callers_takes_no_live_place() {
	let mut hands = Hands::new();
	hands.listener.set_max_waiting(3);
	hands.listener.set_max_accepted(2);
	let (open, conclusion) = hands.dial(START, HAND, port(1));
	hands.accept(START, open.unwrap()).unwrap();
	let waiting: Vec<_> = (2..5).map(|n| hands.dial(START, HAND, port(n)).0.unwrap()).collect();

	let held = remembered(&hands.listener);
	for from in (1000..1100).map(port) {
		let shake = conclusion_info(HAND, hands.induce_from(START, HAND, from));
		let did = hands.packet_from(START, handshake_packet(shake), from);
		assert_eq!(did, Did::Refuse(CoreRejectReason::Backlog.into()));
	}
	assert_eq!(remembered(&hands.listener), held, "a refused caller is remembered");
	assert_eq!(hands.listener.stats().cx_rejected, 100);
	assert_matches!(hands.packet_from(START, conclusion, port(1)), Did::Pass(_));

	// Each kind of answer, and then silence, frees a place.
	hands.accept(START, waiting[0]).unwrap();
	hands.listener.set_max_accepted(3);
	assert!(hands.dial(START, HAND, port(5)).0.is_some());
	assert_matches!(hands.reject(waiting[1]), Did::Refuse(_));
	assert!(hands.dial(START, HAND, port(6)).0.is_some());
	hands.listener.ignore(hands.waiting.remove(&waiting[2]).unwrap());
	assert!(hands.dial(START, HAND, port(7)).0.is_some());
	assert!(hands.dial(START, HAND, port(8)).0.is_none());
	hands.listener.assert_bounded();
	let later = START.saturating_add(idle_timeout());
	hands.listener.handle_timeout(later);
	hands.listener.assert_bounded();
	assert!(hands.dial(later, HAND, port(8)).0.is_some());
}

#[test]
fn lowering_limits_keeps_existing_callers_but_does_not_refill_their_places() {
	let mut hands = Hands::new();
	let (open, conclusion) = hands.dial(START, HAND, port(1));
	let open = open.unwrap();
	hands.accept(START, open).unwrap();
	let [first, second] = [2, 3].map(|n| hands.dial(START, HAND, port(n)).0.unwrap());
	let held = remembered(&hands.listener);

	hands.listener.set_max_waiting(0);
	hands.listener.set_max_accepted(0);
	hands.listener.handle_timeout(START);
	hands.listener.assert_bounded();
	assert_eq!(remembered(&hands.listener), held);
	assert_eq!(hands.packet_from(START, conclusion, port(1)), Did::Pass(open));
	let full = RejectReason::from(CoreRejectReason::Resource);
	assert_eq!(hands.accept(START, first).unwrap_err(), AcceptError::Refused(full));
	assert_eq!(hands.answer(), Did::Refuse(full));
	hands.listener.assert_bounded();

	hands.listener.set_max_accepted(3);
	assert!(hands.dial(START, HAND, port(4)).0.is_none());
	hands.accept(START, second).unwrap();
	assert!(hands.dial(START, HAND, port(4)).0.is_none());
	hands.listener.assert_bounded();
	hands.listener.set_max_waiting(1);
	assert!(hands.dial(START, HAND, port(4)).0.is_some());
	hands.listener.assert_bounded();
}

/// Connections that ended count toward the accepted limit until their cookies expire, so churning
/// through them can't forget one early, and no conclusion opens one again.
#[test]
fn retired_callers_hold_their_place_until_their_cookies_expire() {
	let mut hands = Hands::new();
	hands.listener.set_max_accepted(2);
	let mut conclusions = Vec::new();
	for n in 1..3 {
		let (id, conclusion) = hands.dial(START, HAND, port(n));
		hands.accept(START, id.unwrap()).unwrap();
		hands.listener.remove(id.unwrap());
		conclusions.push((conclusion, port(n)));
	}
	let until = retired(&hands.listener)[0];
	let last = until.saturating_sub(Duration::from_nanos(1));
	for now in [START, last] {
		hands.listener.handle_timeout(now);
		let shake = conclusion_info(HAND, hands.induce_from(now, HAND, port(3)));
		let did = hands.packet_from(now, handshake_packet(shake), port(3));
		assert_eq!(did, Did::Refuse(CoreRejectReason::Resource.into()));
		for (conclusion, from) in &conclusions {
			assert_eq!(hands.packet_from(now, conclusion.clone(), *from), Did::Nothing);
		}
		assert_eq!(retired(&hands.listener).len(), 2);
		hands.listener.assert_bounded();
	}
	hands.listener.handle_timeout(until);
	assert!(hands.dial(until, HAND, port(3)).0.is_some());
}

/// Callers that were asked about while there was room are refused once there is none.
#[test]
fn accepting_past_the_limit_refuses_the_caller() {
	let mut hands = Hands::new();
	hands.listener.set_max_accepted(1);
	let [first, second] = [1, 2].map(|n| hands.dial(START, HAND, port(n)).0.unwrap());
	hands.accept(START, first).unwrap();
	let full = RejectReason::from(CoreRejectReason::Resource);
	assert_eq!(hands.accept(START, second).unwrap_err(), AcceptError::Refused(full));
	assert_eq!(hands.answer(), Did::Refuse(full));
	hands.listener.assert_bounded();
}

/// Refused callers count toward neither limit, not even once they idle out and only their cookies
/// keep them, so refusing a flood never turns a caller away.
#[test]
fn refused_callers_take_no_accepted_place() {
	let mut hands = Hands::new();
	hands.listener.set_max_waiting(1);
	hands.listener.set_max_accepted(1);
	for from in (1000..1100).map(port) {
		let id = hands.dial(START, HAND, from).0.unwrap();
		hands.reject(id);
	}
	let now = START.saturating_add(idle_timeout());
	hands.listener.handle_timeout(now);
	assert_eq!(retired(&hands.listener).len(), 100);
	hands.listener.assert_bounded();
	let id = hands.dial(now, HAND, port(1)).0.unwrap();
	hands.accept(now, id).unwrap();
}

/// A stream ID can carry a token, which nothing the driver holds logs.
#[test]
fn an_incoming_callers_stream_id_stays_out_of_logs() {
	let mut listener = listener();
	let incoming = Call::dial(None).call(&mut listener, START).unwrap();
	assert_eq!(incoming.stream_id(), Some("live"));
	let event = ListenerEvent::Incoming(incoming);
	for shown in [format!("{event:?}"), format!("{listener:?}")] {
		assert!(!shown.contains("live"), "{shown}");
	}
}

/// A conclusion from before version 5 echoing a valid cookie opens no session: the driver would
/// never be asked about one, so nothing could refuse it.
#[test]
fn an_older_version_keeps_no_state() {
	let mut hands = Hands::new();
	let cookie = hands.induce(START, HAND);
	let old = HandshakeControlInfo {
		info: HandshakeVsInfo::V4(SocketType::Datagram),
		..conclusion_info(HAND, cookie)
	};
	assert_eq!(hands.packet(START, handshake_packet(old)), Did::Nothing);
	assert!(hands.listener.callers.is_empty());
	assert_eq!(hands.listener.stats().rx_unsolicited, 1);

	// The same caller can still conclude with the version it was offered.
	assert_matches!(hands.packet(START, conclusion(HAND, cookie)), Did::Ask(_));
}

/// A restart's cookie doesn't depend on the session it replaces, so it still opens a session
/// when that session expires between the restart's induction and its conclusion.
#[test]
fn a_restart_survives_the_previous_route_expiring() {
	let mut hands = Hands::new();
	let old = hands.dial(START, HAND, CALLER.into()).0.expect("first connection");
	hands.accept(START, old).unwrap();
	let expiry = START.saturating_add(idle_timeout());
	let cookie = hands.induce(expiry.saturating_sub(Duration::from_millis(1)), RESTART);
	assert_matches!(hands.packet(expiry, conclusion(RESTART, cookie)), Did::Ask(new) if new != old);
}

/// A caller that retransmits its induction after its session opened gets the same cookie, so
/// its conclusion reaches that session instead of replacing it.
#[test]
fn a_duplicate_induction_does_not_replace_the_session() {
	let mut hands = Hands::new();
	let (id, conclusion) = hands.dial(START, HAND, CALLER.into());
	let id = id.unwrap();
	hands.accept(START, id).unwrap();
	assert_eq!(hands.induce(START, HAND), handshake(conclusion.clone()).syn_cookie);
	assert_eq!(hands.packet(START, conclusion), Did::Pass(id));
}

/// An opened session's conclusion, replayed after the session expires but while its cookie
/// is still accepted, opens nothing.
#[test]
fn an_expired_session_is_not_reopened_by_its_conclusion() {
	let mut hands = Hands::new();
	let (id, conclusion) = hands.dial(START, HAND, CALLER.into());
	hands.accept(START, id.unwrap()).unwrap();
	let expiry = START.saturating_add(idle_timeout());
	hands.listener.handle_timeout(expiry);
	assert_eq!(live(&hands.listener), 0);
	assert_eq!(hands.packet(expiry, conclusion), Did::Nothing);
	hands.listener.handle_timeout(START.saturating_add(2 * COOKIE_BUCKET));
	assert!(
		hands.listener.callers.is_empty(),
		"forgotten once the cookie is refused anyway"
	);
}

/// Each session answers to its own socket id, so the listener's id, which any induction
/// reveals, reaches no open connection.
#[test]
fn a_session_answers_only_to_its_own_socket_id() {
	let mut hands = Hands::new();
	let id = hands.dial(START, HAND, CALLER.into()).0.unwrap();
	let connection = hands.accept(START, id).unwrap();
	let local = connection.engine().settings().local_sockid;
	assert_ne!(local, hands.listener.socket_id);
	let spoofed = control(hands.listener.socket_id, ControlTypes::Shutdown);
	assert_eq!(hands.packet(START, spoofed), Did::Nothing);
	assert_eq!(
		hands.packet(START, control(local, ControlTypes::Shutdown)),
		Did::Pass(id)
	);
}

/// The handshake response advertises the latency both sides settle on, which is the one the
/// connection runs with.
#[test]
fn the_response_advertises_the_negotiated_latency() {
	let mut hands = Hands::new();
	assert!(hands.listener.settings.recv_latency < Duration::from_secs(1));
	assert!(hands.listener.settings.send_latency < Duration::from_secs(2));
	let id = hands.dial(START, HAND, CALLER.into()).0.unwrap();
	let mut connection = hands.accept(START, id).unwrap();
	let response = handshake(parse(&transmit(&mut connection, START).expect("a response")));
	let HandshakeVsInfo::V5(HsV5Info {
		ext_hs: Some(SrtControlPacket::HandshakeResponse(hs)),
		..
	}) = response.info
	else {
		panic!("an HSRSP");
	};
	// The caller asked to send with 1 s and receive with 2 s.
	assert_eq!(hs.recv_latency, 1000);
	assert_eq!(hs.send_latency, 2000);
	assert_eq!(connection.engine().settings().rtt, Duration::from_millis(100));
	let Some(Event::Connected(negotiated)) = connection.poll_event() else {
		panic!("it is connected");
	};
	assert_eq!(negotiated.latency(), Duration::from_secs(1));
	assert_eq!(negotiated.peer_latency(), Duration::from_secs(2));
}

/// A caller that outwaits its session gets another, which nothing done to the first one reaches.
#[test]
fn successive_sessions_at_one_address_have_independent_handles() {
	let mut hands = Hands::new();
	let (old, conclusion) = hands.dial(START, HAND, CALLER.into());
	let old = old.expect("first session");
	let deadline = START.saturating_add(idle_timeout());
	let Did::Ask(current) = hands.packet(deadline, conclusion) else {
		panic!("new session");
	};
	assert_ne!(old, current);
	hands.listener.remove(old);
	assert_eq!(hands.accept(deadline, old).unwrap_err(), AcceptError::Expired);
	hands.accept(deadline, current).unwrap();
}

/// A driver that sleeps until `poll_timeout` wakes exactly when a session idles out and when its
/// retired caller's cookies expire, and never sooner than something is due.
#[test]
fn poll_timeout_wakes_for_each_expiry() {
	let mut hands = Hands::new();
	let id = hands.dial(START, HAND, CALLER.into()).0.unwrap();
	hands.accept(START, id).unwrap();
	let expiry = START.saturating_add(idle_timeout());
	assert_eq!(hands.listener.poll_timeout(), Some(expiry));
	hands.listener.handle_timeout(expiry);
	assert_eq!(live(&hands.listener), 0);

	let until = retired(&hands.listener)[0];
	assert_eq!(hands.listener.poll_timeout(), Some(until));
	hands.listener.handle_timeout(until);
	assert!(hands.listener.callers.is_empty());
	assert_eq!(hands.listener.poll_timeout(), None);
}

/// How many callers' deadlines `work` looks at.
fn visits(work: impl FnOnce()) -> usize {
	let before = VISITS.get();
	work();
	VISITS.get() - before
}

/// A datagram, choosing the next wake, and a wake with nothing due cost the same however many
/// callers are remembered, and remembering one costs a fixed amount until it is forgotten.
#[test]
fn work_does_not_grow_with_remembered_callers() {
	let mut costs = Vec::new();
	for count in [100, 3000] {
		let mut hands = Hands::new();
		let mut now = START;
		let (open, conclusion) = hands.dial(now, HAND, port(1));
		hands.accept(now, open.unwrap()).unwrap();

		// Each caller sends an induction and a conclusion, is refused, idles out, and is forgotten.
		let mut events = 0;
		let total = visits(|| {
			for n in 0..count {
				now = now.saturating_add(Duration::from_millis(1));
				let (id, _) = hands.dial(now, (SocketId(2), SeqNumber(2)), port(1000 + n));
				hands.reject(id.expect("a new caller"));
				if hands.wake(now) == Some(now) {
					hands.listener.handle_timeout(now);
				}
				assert!(hands.wake(now) > Some(now));
			}
			events += 8 * usize::from(count);
		});
		assert_eq!(live(&hands.listener), 1 + usize::from(count));

		let datagram = visits(|| assert_matches!(hands.packet_from(now, conclusion, port(1)), Did::Pass(_)));
		let next = visits(|| assert!(hands.wake(now) > Some(now)));
		let wake = visits(|| hands.listener.handle_timeout(now));
		costs.push((datagram, next, wake));

		let expiry = visits(|| {
			while let Some(next) = hands.wake(now) {
				assert!(next > now, "woke at {now:?} with nothing due");
				now = next;
				hands.listener.handle_timeout(now);
			}
		});
		assert!(hands.listener.callers.is_empty());
		let bound = 2 * CALLERS_PER_ADDRESS * events;
		assert!(total + expiry <= bound, "{total} + {expiry} visits for {count} callers");
	}
	assert_eq!(costs[0], costs[1], "for a datagram, the next wake, and a wake");
}

/// One caller as the listener remembers it.
#[derive(Clone, Debug, PartialEq)]
struct Remembered {
	generation: u64,
	caller: Caller,
	/// When a live session's idle timeout began, and whether it retires once it ends.
	live: Option<(Instant, bool)>,
	/// When its cookies expire.
	until: Instant,
}

type Everyone = std::collections::BTreeMap<SocketAddr, Vec<Remembered>>;

fn remembered(listener: &Listener) -> Everyone {
	let remember = |caller: api::Caller| Remembered {
		generation: caller.generation,
		caller: (SocketId(caller.socket), SeqNumber::new_truncate(caller.sequence)),
		live: session::since(&caller).map(|since| (since, caller.stage != api::Stage::Waiting)),
		until: Instant::from_nanos(caller.until),
	};
	let callers = listener.callers.iter();
	callers
		.map(|(from, address)| {
			let mut callers: Vec<_> = address.all().map(remember).collect();
			callers.sort_by_key(|caller| caller.generation);
			(*from, callers)
		})
		.collect()
}

/// Who is left of `everyone` at `now`, by checking every caller.
fn scan(mut everyone: Everyone, now: Instant, idle: Duration) -> Everyone {
	everyone.retain(|_, callers| {
		callers.retain_mut(|caller| {
			if let Some((_, retires)) = caller.live.filter(|(seen, _)| now - *seen >= idle) {
				caller.live = None;
				return retires && now < caller.until;
			}
			caller.live.is_some() || now < caller.until
		});
		!callers.is_empty()
	});
	everyone
}

/// The earliest deadline among `everyone`, by checking every caller.
fn earliest(everyone: &Everyone, idle: Duration) -> Option<Instant> {
	let callers = everyone.values().flatten();
	callers
		.map(|caller| caller.live.map_or(caller.until, |(seen, _)| seen.saturating_add(idle)))
		.min()
}

#[derive(Clone, Debug)]
enum Op {
	/// Shake hands from an address as one of its callers.
	Dial(u16, u32),
	/// Send an earlier conclusion again, which counts as a packet to the session it opened.
	Conclude(Index),
	Accept(Index),
	Refuse(Index),
	/// The driver ignores a caller, or removes its connection: either ends its session early.
	Ignore(Index),
	Remove(Index),
	/// Time passes with the driver waking for each timer.
	Wait(Duration),
	/// Time passes with the driver busy: no timer runs until something else asks for one.
	Stall(Duration),
	Wake,
}

fn op() -> impl Strategy<Value = Op> {
	let time = || {
		prop_oneof![
			(0..2_000u64).prop_map(Duration::from_millis),
			(0..130u64).prop_map(Duration::from_secs),
		]
	};
	prop_oneof![
		4 => (0..6u16, 0..3u32).prop_map(|(port, caller)| Op::Dial(port, caller)),
		4 => any::<Index>().prop_map(Op::Conclude),
		2 => any::<Index>().prop_map(Op::Accept),
		2 => any::<Index>().prop_map(Op::Refuse),
		1 => any::<Index>().prop_map(Op::Ignore),
		1 => any::<Index>().prop_map(Op::Remove),
		2 => time().prop_map(Op::Wait),
		1 => time().prop_map(Op::Stall),
		1 => Just(Op::Wake),
	]
}

proptest! {
	#![proptest_config(ProptestConfig::with_cases(128))]

	/// Whatever happens to callers, each wake expires exactly those a scan of every caller
	/// would, the driver is never told to wake after the first of them is due, nor again at
	/// once after a wake, and any other input leaves the callers at other addresses alone, but
	/// for forgetting exactly the refused ones older than the last `max_refused`.
	#[test]
	fn wakes_expire_whom_a_full_scan_would(
		// Shorter and longer than a cookie lives.
		idle in prop_oneof![Just(5), Just(90), Just(300)].prop_map(Duration::from_secs),
		// Rarely, sometimes, and never past it.
		max_refused in prop_oneof![Just(0), Just(1), Just(4), Just(REFUSALS)],
		max_waiting in prop_oneof![Just(1), Just(3), Just(MAX_WAITING)],
		max_accepted in prop_oneof![Just(1), Just(3), Just(MAX_ACCEPTED)],
		ops in proptest::collection::vec(op(), 1..60),
	) {
		let mut hands = Hands::new();
		hands.listener.settings.peer_idle_timeout = idle;
		hands.listener.max_refused = max_refused;
		hands.listener.set_max_waiting(max_waiting);
		hands.listener.set_max_accepted(max_accepted);
		let mut now = START;
		let mut sessions = Vec::new();
		let mut refusals = Vec::new();
		let mut conclusions = Vec::new();
		let wake = |listener: &mut Listener, now| {
			let expected = scan(remembered(listener), now, idle);
			listener.handle_timeout(now);
			prop_assert_eq!(remembered(listener), expected);
			prop_assert!(listener.poll_timeout().is_none_or(|at| at > now), "woke at {:?} with nothing due", now);
			listener.assert_bounded();
			Ok(())
		};
		for op in ops {
			let before = remembered(&hands.listener);
			let pick = |index: Index| (!sessions.is_empty()).then(|| *index.get(&sessions));
			// Each caller is answered once.
			let asked = |hands: &Hands, index| pick(index).filter(|id| hands.waiting.contains_key(id));
			let mut touched = None;
			let mut ends = false;
			match op {
				Op::Dial(from, caller) => {
					let (id, conclusion) = hands.dial(now, (SocketId(caller), SeqNumber(caller)), port(from));
					sessions.extend(id);
					conclusions.push((conclusion, port(from)));
					touched = Some(port(from));
				}
				Op::Conclude(index) if !conclusions.is_empty() => {
					let (conclusion, from) = index.get(&conclusions).clone();
					if let Did::Ask(id) = hands.packet_from(now, conclusion, from) {
						sessions.push(id);
					}
					touched = Some(from);
				}
				Op::Accept(index) => if let Some(id) = asked(&hands, index) {
					// The listener had no room.
					if let Err(AcceptError::Refused(_)) = hands.accept(now, id) {
						assert_matches!(hands.answer(), Did::Refuse(_));
						refusals.push(id);
					}
					touched = Some(id.remote);
				},
				Op::Refuse(index) => if let Some(id) = asked(&hands, index) {
					if hands.reject(id) != Did::Nothing {
						refusals.push(id);
					}
					touched = Some(id.remote);
				},
				Op::Ignore(index) => if let Some(id) = asked(&hands, index) {
					let incoming = hands.waiting.remove(&id).expect("it waits");
					hands.listener.ignore(incoming);
					(touched, ends) = (Some(id.remote), true);
				},
				Op::Remove(index) => if let Some(id) = pick(index).filter(|id| !hands.waiting.contains_key(id)) {
					hands.listener.remove(id);
					(touched, ends) = (Some(id.remote), true);
				},
				Op::Conclude(_) => {}
				Op::Wait(time) => {
					let until = now.saturating_add(time);
					while let Some(at) = hands.wake(now).filter(|at| *at <= until) {
						now = at;
						wake(&mut hands.listener, now)?;
					}
					now = until;
				}
				Op::Stall(time) => now = now.saturating_add(time),
				Op::Wake => wake(&mut hands.listener, now)?,
			}
			hands.listener.assert_armed();
			let after = remembered(&hands.listener);
			let forgotten = &refusals[..refusals.len().saturating_sub(max_refused)];
			let forget = |mut everyone: Everyone| {
				everyone.retain(|from, callers| {
					callers.retain(|caller| !forgotten.contains(&ConnectionId { remote: *from, generation: caller.generation }));
					!callers.is_empty()
				});
				everyone
			};
			prop_assert_eq!(&after, &forget(after.clone()), "remembers a refusal past the limit");
			let before = forget(before);
			if let Some(due) = earliest(&after, idle) {
				prop_assert!(hands.wake(now) <= Some(due.max(now)), "sleeps past {:?}", due);
			}
			if let Some(touched) = touched {
				let elsewhere = |everyone: &Everyone| {
					let mut everyone = everyone.clone();
					everyone.remove(&touched);
					everyone
				};
				prop_assert_eq!(elsewhere(&after), elsewhere(&before));
				// Nobody at the address it touches expires early either.
				let callers = |everyone: &Everyone| -> Vec<Caller> {
					everyone.get(&touched).into_iter().flatten().map(|c| c.caller).collect()
				};
				// An answer that takes no time counts from the last one the listener was given.
				let left = callers(&scan(before, hands.listener.now, idle));
				prop_assert!(ends || callers(&after).starts_with(&left), "{:?} lost one of {:?}", touched, left);
			}
		}
	}
}
