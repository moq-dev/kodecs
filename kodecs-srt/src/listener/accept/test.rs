//! What [`Listener`] adds to the API it replaces, which `parity` compares it with.

use rand::{SeedableRng, rngs::StdRng};

use super::*;
use crate::{
	access::CoreRejectReason,
	conn::{Dial, Event, Reason},
	options::{MediaDirection, Passphrase},
};

const START: Instant = Instant::from_elapsed(Duration::from_secs(1));
const LISTENER: ([u8; 4], u16) = ([127, 0, 0, 1], 2000);
const CALLER: ([u8; 4], u16) = ([127, 0, 0, 1], 2001);

fn at(millis: u64) -> Instant {
	START.saturating_add(Duration::from_millis(millis))
}

fn listener() -> Listener {
	Listener::new(START, &Config::default(), &mut StdRng::seed_from_u64(1))
}

fn encryption(passphrase: &str, key_size: KeySize, direction: MediaDirection) -> Encryption {
	Encryption {
		direction,
		key_size,
		passphrase: Passphrase::try_from(passphrase.to_string()).unwrap(),
	}
}

/// A caller of `listener`, over a network that loses nothing.
struct Caller {
	connection: Connection,
	/// Its last datagram.
	sent: Vec<u8>,
}

impl Caller {
	fn dial(encryption: Option<Encryption>) -> Self {
		let dial = Dial {
			remote: LISTENER.into(),
			local: None,
			stream_id: Some("live".parse().unwrap()),
			encryption,
		};
		Self {
			connection: Connection::dial(START, dial, &Config::default(), &mut StdRng::seed_from_u64(2)),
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

fn transmit(connection: &mut Connection, now: Instant) -> Option<Vec<u8>> {
	let mut buf = Vec::new();
	connection.poll_transmit(now, u64::MAX, 1, &mut buf).map(|_| buf)
}

fn parse(datagram: &[u8]) -> Packet {
	Packet::parse(&mut &datagram[..], false).unwrap()
}

fn is_response(datagram: &[u8]) -> bool {
	matches!(
		parse(datagram),
		Packet::Control(ControlPacket {
			control_type: ControlTypes::Handshake(HandshakeControlInfo {
				shake_type: ShakeType::Conclusion,
				..
			}),
			..
		})
	)
}

#[test]
fn a_waiting_caller_is_handed_out_once_until_it_expires() {
	let mut listener = listener();
	let mut caller = Caller::dial(None);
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
	let mut caller = Caller::dial(None);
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
	let mut caller = Caller::dial(None);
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
	let mut caller = Caller::dial(None);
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
	assert!(is_response(&transmit(&mut connection, at(40)).unwrap()));
}

/// A caller waiting for its response would take a SHUTDOWN for nothing, and one after its response
/// for the end of a connection it had.
#[test]
fn a_connection_aborted_at_once_refuses_its_caller() {
	use MediaDirection::*;
	let keys = |direction| encryption("a passphrase", KeySize::AES128, direction);
	for encrypted in [None, Some((Send, Receive)), Some((Receive, Send))] {
		let mut listener = listener();
		let mut caller = Caller::dial(encrypted.map(|(theirs, _)| keys(theirs)));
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
		let reason = CoreRejectReason::Close.into();
		let Packet::Control(ControlPacket {
			control_type: ControlTypes::Handshake(shake),
			..
		}) = parse(&refusal)
		else {
			panic!("not a handshake: {refusal:?}");
		};
		assert_eq!(shake.shake_type, ShakeType::Rejection(reason));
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
	let incoming = Caller::dial(None).call(&mut listener, START).unwrap();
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
		let mut caller = Caller::dial(caller);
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
	let mut caller = Caller::dial(None);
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
	let caller = &mut Caller::dial(None).connection;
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
	let mut caller = Caller::dial(None);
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
	let mut caller = Caller::dial(None);
	listener.handle_timeout(at(4_000));
	let incoming = caller.call(&mut listener, START).unwrap();
	assert_eq!(listener.poll_timeout(), Some(at(9_000)));
	listener.accept(at(8_000), incoming, None).unwrap();
}
