//! A call and the listener it reaches, over a simulated network.

use std::time::Duration;

use bytes::Bytes;
use rand::{SeedableRng, rngs::StdRng};

use super::{
	peer::{CALLER, LISTENER, parse, transmit},
	simulator::*,
};
use crate::{
	Config, Connection, Dial, Encryption, Event, Instant, KeySize, Listener, ListenerEvent, MediaDirection, Reason,
	Received,
	access::CoreRejectReason,
	packet::{DataEncryption, Packet},
};

/// How a call ended up, once it connected or closed.
struct Call {
	now: Instant,
	caller: Connection,
	/// How it closed, unless it connected.
	closed: Option<Reason>,
	/// The listener's end, if it accepted the call.
	accepted: Option<Connection>,
}

/// Call a listener that accepts any caller under `ours`, over `link`.
fn call(config: &Config, theirs: Option<Encryption>, ours: Option<Encryption>, link: Link, seed: u64) -> Call {
	let start = Instant::ZERO;
	let dial = Dial {
		remote: LISTENER.into(),
		local: None,
		stream_id: None,
		encryption: theirs,
	};
	let mut caller = Connection::dial(start, dial, config, &mut StdRng::seed_from_u64(2));
	let mut listener = Listener::new(start, &Config::default(), &mut StdRng::seed_from_u64(1));
	let mut accepted: Option<Connection> = None;
	let mut network = Network::new(link, seed);
	let mut buf = Vec::new();
	let mut now = start;
	loop {
		while let Some((to, datagram)) = network.receive(now) {
			if to == To::Sender {
				caller.handle(now, Received::new(LISTENER.into(), None, &datagram[..]));
				continue;
			}
			match listener.handle(now, Received::new(CALLER.into(), None, &datagram[..])) {
				Some(ListenerEvent::Incoming(incoming)) => {
					accepted = listener.accept(now, incoming, ours.clone()).ok().map(|(_, c)| c);
				}
				Some(ListenerEvent::Connection(_, received)) => {
					accepted.as_mut().expect("it opened").handle(now, received);
				}
				None => {}
			}
		}
		caller.handle_timeout(now);
		while let Some(datagram) = transmit(&mut caller, now) {
			network.send(now, To::Receiver, &datagram);
		}
		while listener.poll_transmit(&mut buf).is_some() {
			network.send(now, To::Sender, &buf);
		}
		while let Some(datagram) = accepted.as_mut().and_then(|connection| transmit(connection, now)) {
			network.send(now, To::Sender, &datagram);
		}
		if let Some(event) = caller.poll_event() {
			return Call {
				now,
				caller,
				closed: match event {
					Event::Closed(reason) => Some(reason),
					Event::Connected(_) => None,
				},
				accepted,
			};
		}
		let wakes = [caller.poll_timeout(), network.next_arrival()];
		now = wakes.into_iter().flatten().min().expect("the call goes on");
	}
}

#[test]
fn precise_ts0() {
	let rtt2 = Duration::from_millis(500);
	let start = Instant::ZERO;
	let call = call(&Config::default(), None, None, Link::clean(rtt2), 0);
	assert_eq!(call.closed, None);

	// The caller times its induction round trip.
	let caller = call.caller.engine().settings();
	assert_eq!(caller.rtt, rtt2 * 2);
	assert_eq!(caller.socket_start_time, start.saturating_add(rtt2 * 2));
	// The listener answered the induction without keeping state, so it starts from libsrt's
	// initial 100ms RTT, half of it before the conclusion arrived; each receiver re-anchors
	// its clock on the first packet it gets.
	let handshake_rtt = Duration::from_millis(100);
	let accepted = call.accepted.expect("the listener accepted");
	let listener = accepted.engine().settings();
	assert_eq!(listener.rtt, handshake_rtt);
	assert_eq!(
		listener.socket_start_time,
		start.saturating_add(rtt2 * 3).saturating_sub(handshake_rtt / 2)
	);
}

/// A call repeats what is lost for as long as it lasts, and past that says it timed out.
#[test]
fn lossy_connect() {
	let connected = |loss| {
		let calls = (0..100).filter(|seed| {
			let link = Link::lossy(Duration::from_millis(20), Duration::from_millis(20), loss);
			let call = call(&Config::default(), None, None, link, *seed);
			match call.closed {
				None => assert!(call.accepted.is_some(), "only an accepted call connects"),
				Some(reason) => {
					assert_eq!(reason, Reason::Timeout);
					assert_eq!(call.now, Instant::from_elapsed(Duration::from_secs(3)));
				}
			}
			call.closed.is_none()
		});
		calls.count()
	};
	// Each of the 30 tries in 3 s crosses the link twice, and the handshake needs two to.
	assert_eq!(connected(0.4), 100);
	assert!((1..100).contains(&connected(0.8)));
}

fn encryption(direction: MediaDirection, key_size: KeySize) -> Option<Encryption> {
	Some(Encryption {
		direction,
		key_size,
		passphrase: "a passphrase".to_string().try_into().unwrap(),
	})
}

fn encrypted_call(size: KeySize, minimum: KeySize) -> Call {
	call(
		&Config::default(),
		encryption(MediaDirection::Send, size),
		encryption(MediaDirection::Receive, minimum),
		Link::clean(Duration::from_millis(20)),
		0,
	)
}

#[test]
fn listener_key_size_policy() {
	use KeySize::*;
	for (minimum, acceptable) in [
		(Unspecified, &[AES128, AES192, AES256][..]),
		(AES128, &[AES128, AES192, AES256][..]),
		(AES192, &[AES192, AES256][..]),
		(AES256, &[AES256][..]),
	] {
		for size in [AES128, AES192, AES256] {
			let call = encrypted_call(size, minimum);
			if acceptable.contains(&size) {
				let listener = call.accepted.unwrap();
				assert_eq!(listener.engine().stream_keys().unwrap().key_size(), size);
			} else {
				assert_eq!(call.closed, Some(Reason::Refused(CoreRejectReason::Unsecure.into())));
			}
		}
	}
}

/// An accepted caller keeps its chosen key size and data crosses encrypted.
#[test]
fn encrypted_connect() {
	let Call {
		mut now,
		mut caller,
		accepted,
		..
	} = encrypted_call(KeySize::AES192, KeySize::AES128);
	let mut listener = accepted.unwrap();
	assert!(matches!(listener.poll_event(), Some(Event::Connected(_))));
	let caller_keys = caller.engine().stream_keys().expect("the caller encrypts");
	assert_eq!(Some(caller_keys), listener.engine().stream_keys());
	assert_eq!(caller_keys.key_size(), KeySize::AES192);

	let payload = Bytes::from_static(b"encrypted payload");
	caller.send(now, now, payload.clone()).unwrap();
	let mut data = 0;
	let received = loop {
		caller.handle_timeout(now);
		while let Some(datagram) = transmit(&mut caller, now) {
			if let Packet::Data(sent) = parse(&datagram) {
				data += 1;
				assert_ne!(sent.encryption, DataEncryption::None);
				assert_ne!(sent.payload, payload);
			}
			listener.handle(now, Received::new(CALLER.into(), None, &datagram[..]));
		}
		listener.handle_timeout(now);
		if let Some((_, received)) = listener.poll_recv(now) {
			break received;
		}
		now = [caller.poll_timeout(), listener.poll_timeout()]
			.into_iter()
			.flatten()
			.min()
			.unwrap();
	};
	assert_eq!(received, payload);
	assert_ne!(data, 0);
}
