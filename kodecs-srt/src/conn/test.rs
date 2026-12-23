//! What [`Connection`] adds to the API it replaces, which `parity` compares it with.

use rand::{SeedableRng, rngs::StdRng};

use super::{
	parity::{CALLER, LISTENER, Peer, serialize},
	*,
};
use crate::settings::ConnInitSettings;

const START: Instant = Instant::from_elapsed(Duration::from_secs(1));

fn dial(local: Option<IpAddr>, config: &Config) -> Connection {
	let dial = Dial {
		remote: LISTENER.into(),
		local,
		stream_id: None,
		encryption: None,
	};
	Connection::dial(START, dial, config, &mut StdRng::seed_from_u64(1))
}

fn transmit(connection: &mut Connection, now: Instant) -> Option<Vec<u8>> {
	let mut buf = Vec::new();
	connection.poll_transmit(now, u64::MAX, 1, &mut buf).map(|_| buf)
}

fn is_shutdown(datagram: &[u8]) -> bool {
	datagram.get(..2) == Some(&[0x80, 5])
}

/// A connection open at [`START`], with a listener that answers at once.
struct Open {
	connection: Connection,
	peer: Peer,
}

impl Open {
	fn new() -> Self {
		let mut open = Self {
			connection: dial(None, &Config::default()),
			peer: Peer::new(START, ConnInitSettings::default(), false, &mut StdRng::seed_from_u64(2)),
		};
		open.settle(START);
		let Some(Event::Connected(negotiated)) = open.connection.poll_event() else {
			panic!("the call connects");
		};
		assert_eq!(negotiated.latency(), Duration::from_millis(120));
		assert_eq!(negotiated.peer_latency(), Duration::from_millis(120));
		assert_eq!(negotiated.max_payload(), 1_316);
		open
	}

	/// Carry datagrams both ways until neither side has any at `now`.
	fn settle(&mut self, now: Instant) {
		loop {
			let mut out = Vec::new();
			self.connection.handle_timeout(now);
			while let Some(datagram) = transmit(&mut self.connection, now) {
				self.peer.handle(now, &datagram, &mut out);
			}
			self.peer.drive(now, &mut out);
			if out.is_empty() {
				return;
			}
			for packet in &out {
				self.connection
					.handle(now, Received::new(LISTENER.into(), None, &serialize(packet)[..]));
			}
		}
	}
}

#[test]
fn an_unanswered_call_repeats_then_times_out() {
	let mut connection = dial(None, &Config::default());
	let first = transmit(&mut connection, START).expect("the call starts at once");
	for tenths in 1..30 {
		let at = START.saturating_add(Duration::from_millis(100) * tenths);
		assert_eq!(connection.poll_timeout(), Some(at));
		connection.handle_timeout(at);
		assert_eq!(transmit(&mut connection, at).as_ref(), Some(&first));
		assert_eq!(transmit(&mut connection, at), None);
		assert_eq!(connection.poll_event(), None);
	}
	let end = START.saturating_add(Duration::from_secs(3));
	assert_eq!(connection.poll_timeout(), Some(end));
	connection.handle_timeout(end);
	assert_eq!(transmit(&mut connection, end), None);
	assert_eq!(connection.poll_event(), Some(Event::Closed(Reason::Timeout)));
	assert_eq!((connection.poll_event(), connection.poll_timeout()), (None, None));
}

#[test]
fn an_abort_tells_the_peer_before_it_is_over() {
	let mut open = Open::new();
	let connection = &mut open.connection;
	connection.send(START, START, Bytes::from_static(b"dropped")).unwrap();
	connection.abort(START);
	assert_eq!(connection.poll_event(), None, "the SHUTDOWN has yet to leave");
	assert_eq!(connection.poll_timeout(), Some(START));
	assert!(is_shutdown(&transmit(connection, START).unwrap()));
	assert_eq!(transmit(connection, START), None);
	assert_eq!(connection.poll_event(), Some(Event::Closed(Reason::Aborted)));
}

#[test]
fn a_lost_socket_sends_nothing_more() {
	let mut open = Open::new();
	let connection = &mut open.connection;
	connection.abort(START);
	connection.disconnect(START);
	assert_eq!(transmit(connection, START), None);
	assert_eq!(connection.poll_event(), Some(Event::Closed(Reason::Aborted)));
}

/// The peer may miss the one SHUTDOWN a close sends and keep streaming, or the application stop
/// reading.
#[test]
fn a_close_ends_though_the_peer_streams_on() {
	for reads in [true, false] {
		let mut open = Open::new();
		open.connection.close(START);
		let mut closed = None;
		for millis in (0..2_000).step_by(10) {
			let now = START.saturating_add(Duration::from_millis(millis));
			// Nothing the caller sends arrives.
			while transmit(&mut open.connection, now).is_some() {}
			let peer = open.peer.connection.as_mut().unwrap();
			peer.handle_data_input(now, Some((now, Bytes::from_static(b"media"))));
			let mut out = Vec::new();
			open.peer.drive(now, &mut out);
			for packet in &out {
				open.connection
					.handle(now, Received::new(LISTENER.into(), None, &serialize(packet)[..]));
			}
			open.connection.handle_timeout(now);
			while reads && open.connection.poll_recv(now).is_some() {}
			if let Some(event) = open.connection.poll_event() {
				closed = Some((millis, event));
				break;
			}
		}
		let (millis, event) = closed.expect("the close ends");
		assert_eq!(event, Event::Closed(Reason::Local));
		// Twice the peer's latency to deliver, twice ours to release, and the step past them.
		assert!(millis <= 490, "closed after {millis} ms");
	}
}

#[test]
fn a_burst_shares_sends_no_larger_than_udp_carries() {
	let mut open = Open::new();
	let connection = &mut open.connection;
	for _ in 0..200 {
		connection.send(START, START, vec![7; 1_316].into()).unwrap();
	}
	connection.send(START, START, vec![7; 10].into()).unwrap();
	let mut buf = Vec::new();
	let mut datagrams = 0;
	let mut largest = 0;
	// A driver this late owes many packets at once.
	for millis in (0..1_000).step_by(100) {
		let now = START.saturating_add(Duration::from_millis(millis));
		connection.handle_timeout(now);
		while let Some(transmit) = connection.poll_transmit(now, 0, usize::MAX, &mut buf) {
			assert!(buf.len() <= 65_507);
			assert_eq!(transmit.retransmitted, 0);
			let segment = transmit.segment_size.unwrap_or(buf.len());
			largest = largest.max(buf.chunks(segment).len());
			datagrams += buf.chunks(segment).filter(|datagram| datagram[0] & 0x80 == 0).count();
		}
	}
	assert_eq!(datagrams, 201);
	assert_eq!(largest, 65_507 / 1_332);
}

#[test]
fn joined_repairs_share_one_budget() {
	let mut open = Open::new();
	for _ in 0..8 {
		open.connection.send(START, START, vec![7; 1_316].into()).unwrap();
	}
	let at = |millis| START.saturating_add(Duration::from_millis(millis));
	let mut sent = Vec::new();
	for now in (0..10).map(at) {
		open.connection.handle_timeout(now);
		sent.extend(std::iter::from_fn(|| transmit(&mut open.connection, now)));
	}
	assert_eq!(sent.len(), 8);
	// Only the last arrives, so the peer asks for the rest.
	let mut out = Vec::new();
	open.peer.handle(at(10), &sent[7], &mut out);
	open.peer.drive(at(10), &mut out);
	for packet in &out {
		open.connection
			.handle(at(10), Received::new(LISTENER.into(), None, &serialize(packet)[..]));
	}
	open.connection.handle_timeout(at(10));
	// By now the driver owes several.
	open.connection.handle_timeout(at(15));
	let mut buf = Vec::new();
	let sent = open
		.connection
		.poll_transmit(at(15), 3 * 1_316 + 1, usize::MAX, &mut buf)
		.unwrap();
	assert_eq!(sent.retransmitted, 3 * 1_316);
	assert_eq!(open.connection.poll_transmit(at(15), 1, usize::MAX, &mut buf), None);
	// What it refused comes again.
	for now in (20..60).map(at) {
		open.settle(now);
	}
	let peer = open.peer.connection.unwrap();
	assert_eq!(peer.snapshot(at(60)).rx_unique_data, 8);
}

#[test]
fn replies_leave_from_the_address_the_peer_reached() {
	let [any, first, second]: [IpAddr; 3] = ["0.0.0.0", "192.0.2.1", "192.0.2.2"].map(|ip| ip.parse().unwrap());
	let mut connection = dial(Some(any), &Config::default());
	let mut buf = Vec::new();
	let sent = connection.poll_transmit(START, 0, 1, &mut buf).unwrap();
	assert_eq!(sent.local, None, "the socket chooses");

	let mut peer = Peer::new(START, ConnInitSettings::default(), false, &mut StdRng::seed_from_u64(2));
	let mut answer = |datagram: &[u8]| {
		let mut out = Vec::new();
		peer.handle(START, datagram, &mut out);
		serialize(&out[0])
	};
	let induction = answer(&buf);
	connection.handle(START, Received::new(LISTENER.into(), Some(first), &induction[..]));
	let sent = connection.poll_transmit(START, 0, 1, &mut buf).unwrap();
	assert_eq!(sent.local, Some(first));

	let conclusion = answer(&buf);
	// Neither a stranger's datagram nor one for another connection moves it.
	connection.handle(START, Received::new(CALLER.into(), Some(second), &conclusion[..]));
	let mut elsewhere = conclusion.clone();
	elsewhere[12] ^= 1;
	connection.handle(START, Received::new(LISTENER.into(), Some(second), &elsewhere[..]));
	connection.handle(START, Received::new(LISTENER.into(), None, &conclusion[..]));
	assert!(matches!(connection.poll_event(), Some(Event::Connected(_))));
	connection.send(START, START, Bytes::from_static(b"media")).unwrap();
	let now = START.saturating_add(Duration::from_millis(10));
	connection.handle_timeout(now);
	assert_eq!(
		connection.poll_transmit(now, 0, 1, &mut buf).unwrap().local,
		Some(first)
	);

	connection.handle(now, Received::new(LISTENER.into(), Some(second), &conclusion[..]));
	connection.abort(now);
	assert_eq!(
		connection.poll_transmit(now, 0, 1, &mut buf).unwrap().local,
		Some(second)
	);
}

#[test]
fn a_clock_that_steps_back_stands_still() {
	let mut open = Open::new();
	let later = START.saturating_add(Duration::from_secs(1));
	open.settle(later);
	open.connection.handle_timeout(START);
	open.connection
		.send(START, START, Bytes::from_static(b"media"))
		.unwrap();
	assert!(open.connection.poll_timeout().unwrap() >= later);
	assert_eq!(open.connection.stats(START), open.connection.stats(later));
}

#[test]
fn malformed_datagrams_are_counted_once_open() {
	let mut connection = dial(None, &Config::default());
	connection.handle(START, Received::new(LISTENER.into(), None, &b"junk"[..]));
	assert_eq!(connection.stats(START), SocketStatistics::default());
	let mut open = Open::new();
	open.connection
		.handle(START, Received::new(LISTENER.into(), None, &b"junk"[..]));
	assert_eq!(open.connection.stats(START).rx_parse_errors, 1);
}

#[test]
fn a_config_holds_only_values_the_handshake_carries() {
	let config = Config::default;
	let past = Duration::from_millis(65_536);
	assert_eq!(config().with_latency(past), Err(ConfigError::Latency(past)));
	assert_eq!(config().with_peer_latency(past), Err(ConfigError::Latency(past)));
	assert_eq!(
		config().with_idle_timeout(Duration::ZERO),
		Err(ConfigError::IdleTimeout)
	);
	for payload in [0, 1_457] {
		assert_eq!(
			config().with_max_payload(payload),
			Err(ConfigError::MaxPayload(payload))
		);
	}
	for buffer in [46_591, 38_400_001] {
		assert_eq!(config().with_buffer(buffer), Err(ConfigError::Buffer(buffer)));
	}
	let longest = Duration::from_millis(65_535);
	for (latency, payload, buffer) in [(Duration::ZERO, 1, 46_592), (longest, 1_456, 38_400_000)] {
		config()
			.with_latency(latency)
			.and_then(|config| config.with_peer_latency(latency))
			.and_then(|config| config.with_max_payload(payload))
			.and_then(|config| config.with_buffer(buffer))
			.unwrap();
	}
}
