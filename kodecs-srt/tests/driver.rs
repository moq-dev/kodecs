//! A driver written against the public API alone: a caller dials a listener, which accepts its
//! stream id, and a payload crosses the connection they open, which then closes. Every datagram goes
//! through a buffer, as it would across a socket.

use std::time::Duration;

use bytes::Bytes;
use kodecs_srt::{Config, Connection, ConnectionId, Dial, Event, Instant, Listener, ListenerEvent, Reason, Received};
use rand::{Rng, SeedableRng, rngs::StdRng};

const CALLER: ([u8; 4], u16) = ([127, 0, 0, 1], 5000);
const LISTENER: ([u8; 4], u16) = ([127, 0, 0, 1], 6000);
const STEP: Duration = Duration::from_millis(10);

#[test]
fn a_connection_sends_a_listener_a_payload() {
	let mut now = Instant::ZERO;
	let mut rng = StdRng::seed_from_u64(0);
	let mut seed = [0; 32];
	rng.fill_bytes(&mut seed);
	let mut listener = Listener::new(now, &Config::default(), seed);
	let dial = Dial {
		remote: LISTENER.into(),
		local: None,
		stream_id: Some("live".parse().unwrap()),
		encryption: None,
	};
	rng.fill_bytes(&mut seed);
	let mut caller = Connection::dial(now, dial, &Config::default(), seed);
	let mut accepted: Option<(ConnectionId, Connection)> = None;
	let (mut buf, mut events, mut received) = (Vec::new(), [Vec::new(), Vec::new()], Vec::new());
	let mut due = now;
	while events
		.iter()
		.any(|events| !matches!(events.last(), Some(Event::Closed(_))))
	{
		assert!(
			now < Instant::from_elapsed(Duration::from_secs(10)),
			"they never closed"
		);
		now = now.saturating_add(STEP);
		caller.handle_timeout(now);
		while let Some(transmit) = caller.poll_transmit(now, u64::MAX, 1, &mut buf) {
			assert_eq!(transmit.remote, LISTENER.into());
			match listener.handle(now, Received::new(CALLER.into(), None, &buf[..])) {
				Some(ListenerEvent::Incoming(incoming)) => {
					assert_eq!(incoming.stream_id(), Some("live"));
					accepted = Some(listener.accept(now, incoming, None).unwrap());
				}
				Some(ListenerEvent::Connection(id, received)) => {
					let (open, connection) = accepted.as_mut().unwrap();
					assert_eq!(id, *open);
					connection.handle(now, received);
				}
				_ => {}
			}
		}
		listener.handle_timeout(now);
		while let Some(transmit) = listener.poll_transmit(&mut buf) {
			assert_eq!(transmit.remote, CALLER.into());
			caller.handle(now, Received::new(LISTENER.into(), None, &buf[..]));
		}
		if let Some((id, connection)) = &mut accepted {
			connection.handle_timeout(now);
			while connection.poll_transmit(now, u64::MAX, 1, &mut buf).is_some() {
				caller.handle(now, Received::new(LISTENER.into(), None, &buf[..]));
			}
			while let Some((_, payload)) = connection.poll_recv(now) {
				received.push((now, payload));
			}
			while let Some(event) = connection.poll_event() {
				if matches!(event, Event::Closed(_)) {
					listener.remove(*id);
				}
				events[1].push(event);
			}
		}
		while let Some(event) = caller.poll_event() {
			if let Event::Connected(negotiated) = event {
				due = now.saturating_add(negotiated.peer_latency());
				caller.send(now, now, Bytes::from_static(b"hello")).unwrap();
				caller.close(now);
			}
			events[0].push(event);
		}
	}
	assert!(matches!(
		events.each_ref().map(Vec::as_slice),
		[
			[Event::Connected(_), Event::Closed(Reason::Local)],
			[Event::Connected(_), Event::Closed(Reason::Shutdown)]
		]
	));
	let [(released, payload)] = &received[..] else {
		panic!("one payload arrives, not {received:?}");
	};
	assert_eq!(payload, &Bytes::from_static(b"hello"));
	// The receiver holds it for the latency the handshake settled on, and no longer.
	assert!(
		(due..due.saturating_add(2 * STEP)).contains(released),
		"released at {released:?}, due at {due:?}"
	);
}
