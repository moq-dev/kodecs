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
	packet::{ControlPacket, ControlTypes, DataEncryption, Packet, ShakeType, TimeStamp},
};

const DELAY: Duration = Duration::from_millis(34);

/// A call to a listener that accepts anyone, up to now.
struct Call {
	now: Instant,
	caller: Connection,
	/// How it closed, unless it connected.
	closed: Option<Reason>,
	listener: Listener,
	/// The listener's end, if it accepted the call.
	accepted: Option<Connection>,
	ours: Option<Encryption>,
	network: Network,
	/// Each datagram that arrived.
	heard: Vec<(To, Vec<u8>)>,
}

/// Call a listener that accepts any caller under `ours`, over `link`, until it connects or closes.
fn call(config: &Config, theirs: Option<Encryption>, ours: Option<Encryption>, link: Link, seed: u64) -> Call {
	let now = Instant::ZERO;
	let dial = Dial {
		remote: LISTENER.into(),
		local: None,
		stream_id: None,
		encryption: theirs,
	};
	let mut call = Call {
		now,
		caller: Connection::dial(now, dial, config, &mut StdRng::seed_from_u64(2)),
		closed: None,
		listener: Listener::new(now, &Config::default(), &mut StdRng::seed_from_u64(1)),
		accepted: None,
		ours,
		network: Network::new(link, seed),
		heard: Vec::new(),
	};
	loop {
		call.turn();
		if let Some(event) = call.caller.poll_event() {
			if let Event::Closed(reason) = event {
				call.closed = Some(reason);
			}
			return call;
		}
		call.sleep();
	}
}

impl Call {
	fn deliver(&mut self, to: To, datagram: &[u8]) {
		let now = self.now;
		if to == To::Sender {
			return self.caller.handle(now, Received::new(LISTENER.into(), None, datagram));
		}
		match self.listener.handle(now, Received::new(CALLER.into(), None, datagram)) {
			Some(ListenerEvent::Incoming(incoming)) => {
				let accepted = self.listener.accept(now, incoming, self.ours.clone());
				self.accepted = accepted.ok().map(|(_, connection)| connection);
			}
			Some(ListenerEvent::Connection(_, received)) => {
				self.accepted.as_mut().expect("it opened").handle(now, received);
			}
			None => {}
		}
	}

	/// Take what arrived by now, run every timer, and send what there is.
	fn turn(&mut self) {
		let now = self.now;
		while let Some((to, datagram)) = self.network.receive(now) {
			self.deliver(to, &datagram);
			self.heard.push((to, datagram));
		}
		let mut buf = Vec::new();
		while self.listener.poll_transmit(&mut buf).is_some() {
			self.network.send(now, To::Sender, &buf);
		}
		let ends = [
			(Some(&mut self.caller), To::Receiver),
			(self.accepted.as_mut(), To::Sender),
		];
		for (end, to) in ends {
			let Some(end) = end else { continue };
			end.handle_timeout(now);
			while let Some(datagram) = transmit(end, now) {
				self.network.send(now, to, &datagram);
			}
		}
		if let Some(event) = self.accepted.as_mut().and_then(Connection::poll_event) {
			assert!(matches!(event, Event::Connected(_)), "{event:?}");
		}
	}

	/// The timestamps of the conclusions that arrived, in order.
	fn listener_heard_conclusions(&self) -> Vec<TimeStamp> {
		let conclusion = |(_, datagram): &(To, Vec<u8>)| match parse(datagram) {
			Packet::Control(ControlPacket {
				timestamp,
				control_type: ControlTypes::Handshake(shake),
				..
			}) if shake.shake_type == ShakeType::Conclusion => Some(timestamp),
			_ => None,
		};
		let to_listener = self.heard.iter().filter(|(to, _)| *to == To::Receiver);
		to_listener.filter_map(conclusion).collect()
	}

	/// Check that media each end sends now over a clean link of [`DELAY`] comes out of the other a
	/// latency after it arrives.
	fn assert_clocks(&mut self, context: &impl std::fmt::Debug) {
		let sent = self.now;
		for end in [&mut self.caller, self.accepted.as_mut().unwrap()] {
			end.send(sent, sent, Bytes::from_static(b"media")).unwrap();
		}
		let arrived = sent.saturating_add(DELAY);
		let due = arrived.saturating_add(Duration::from_millis(120));
		let mut released = [None; 2];
		while released.contains(&None) {
			self.turn();
			let ends = [&mut self.caller, self.accepted.as_mut().unwrap()];
			for (end, released) in ends.into_iter().zip(&mut released) {
				if let Some((at, _)) = end.poll_recv(self.now) {
					*released = Some((at, self.now));
				}
			}
			self.sleep();
		}
		assert_eq!(
			released,
			[Some((arrived, due)); 2],
			"at the caller, then the listener: {context:?}"
		);
	}

	/// Wait until something is due.
	fn sleep(&mut self) {
		let wakes = [
			self.caller.poll_timeout(),
			self.accepted.as_ref().and_then(Connection::poll_timeout),
			self.network.next_arrival(),
		];
		self.now = wakes.into_iter().flatten().min().expect("the call goes on");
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
	// initial 100ms RTT, half of it before the conclusion arrived. That is only its own clock: it
	// reads the caller's from the conclusion.
	let handshake_rtt = Duration::from_millis(100);
	let accepted = call.accepted.expect("the listener accepted");
	let listener = accepted.engine().settings();
	assert_eq!(listener.rtt, handshake_rtt);
	assert_eq!(
		listener.socket_start_time,
		start.saturating_add(rtt2 * 3).saturating_sub(handshake_rtt / 2)
	);
}

/// A copy of any datagram the call has exchanged, such as an induction's answer that echoes our own
/// timestamp, says nothing of the peer's clock however late it comes.
#[test]
fn a_late_copy_leaves_the_clock_alone() {
	const LATE: Duration = Duration::from_millis(800);
	let connect = || call(&Config::default(), None, None, Link::clean(DELAY), 0);

	let heard = connect().heard;
	assert_eq!(heard.len(), 4, "both halves of the handshake");
	for (to, datagram) in heard {
		let mut call = connect();
		call.now = call.now.saturating_add(LATE);
		call.deliver(to, &datagram);
		call.turn();
		// What that made either end answer arrives before any media.
		call.now = call.now.saturating_add(DELAY);
		call.turn();
		call.assert_clocks(&parse(&datagram));
	}
}

/// Whichever of its conclusions reaches the listener, and whichever answer reaches the caller, sets the
/// clock right.
#[test]
fn a_repeated_handshake_sets_the_clock() {
	let mut repeated = [0; 2];
	for seed in 0..100 {
		let mut call = call(
			&Config::default(),
			None,
			None,
			Link::lossy(DELAY, Duration::ZERO, 0.4),
			seed,
		);
		if call.closed.is_some() {
			continue;
		}
		let answered = call.listener_heard_conclusions();
		repeated[0] += usize::from(answered[0] != TimeStamp::MIN);
		repeated[1] += usize::from(answered.len() > 1);
		call.network = Network::new(Link::clean(DELAY), seed);
		call.assert_clocks(&seed);
	}
	assert!(repeated.iter().all(|count| *count > 0), "{repeated:?}");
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
