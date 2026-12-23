//! A driver written against the public API alone: a caller dials a listener, which accepts its
//! stream id, and a payload crosses the connection they open. Every packet goes through
//! [`Packet::serialize`] and [`Packet::parse`], as it would across a socket.

use std::{net::SocketAddr, time::Duration};

use bytes::Bytes;
use kodecs_srt::{
	Config, ConnectionId, Dial, Event, Instant, Listener, ListenerEvent, Reason, Received,
	caller::{ConclusionStep, Connect, InductionStep},
	connection::{Connection, DuplexConnection},
	listener::{AccessControlResponse, Action, Input, MultiplexListener, NextInputContext},
	options::SocketOptions,
	packet::Packet,
	settings::ConnInitSettings,
};
use rand::{SeedableRng, rngs::StdRng};

const CALLER: ([u8; 4], u16) = ([127, 0, 0, 1], 5000);
const LISTENER: ([u8; 4], u16) = ([127, 0, 0, 1], 6000);
const STEP: Duration = Duration::from_millis(10);

/// The packet a peer parses from the bytes this one sends.
fn wire(packet: &Packet) -> Packet {
	let mut bytes = Vec::new();
	packet.serialize(&mut bytes);
	Packet::parse(&mut &bytes[..], false).expect("a packet parses as it was serialized")
}

/// Feed the listener `packets` from the caller, accepting any handshake that asks for `live`,
/// and return what it sends back, with the connection it opens.
fn listen(
	listener: &mut MultiplexListener,
	now: Instant,
	packets: impl IntoIterator<Item = Packet>,
) -> (Vec<Packet>, Option<Connection>) {
	let (mut sent, mut opened) = (Vec::new(), None);
	for packet in packets {
		let mut input = Input::Packet(Ok((packet, CALLER.into())));
		let mut answer = None;
		loop {
			let action = listener.handle_input(now, input);
			let next = NextInputContext::for_action(&action);
			match action {
				Action::SendPacket((packet, to)) => {
					assert_eq!(to, CALLER.into());
					sent.push(wire(&packet));
				}
				Action::RequestAccess(session, request) => {
					assert_eq!(request.stream_id.as_deref().map(String::as_str), Some("live"));
					answer = Some((session, AccessControlResponse::Accepted(None)));
				}
				Action::OpenConnection(_, opening) => {
					let (packet, connection) = *opening;
					sent.extend(packet.map(|(packet, _)| wire(&packet)));
					opened = Some(connection);
				}
				Action::WaitForInput => match answer.take() {
					Some(answer) => {
						input = Input::AccessResponse(Some(answer));
						continue;
					}
					None => break,
				},
				action => panic!("unexpected {action:?}"),
			}
			input = next.input_from(Ok::<_, ()>(()));
		}
	}
	(sent, opened)
}

/// Deliver everything `from` has to send to `to`.
fn pump(now: Instant, from: &mut DuplexConnection, from_addr: SocketAddr, to: &mut DuplexConnection) {
	while let Some((packet, _)) = from.next_packet(now) {
		to.handle_packet_input(now, Ok((wire(&packet), from_addr)));
	}
}

/// A [`Listener`] and the [`kodecs_srt::Connection`]s at both ends do the same without a driver
/// reporting back, and close.
#[test]
fn a_connection_sends_a_listener_a_payload() {
	let mut now = Instant::ZERO;
	let mut rng = StdRng::seed_from_u64(0);
	let mut listener = Listener::new(now, &Config::default(), &mut rng);
	let dial = Dial {
		remote: LISTENER.into(),
		local: None,
		stream_id: Some("live".parse().unwrap()),
		encryption: None,
	};
	let mut caller = kodecs_srt::Connection::dial(now, dial, &Config::default(), &mut rng);
	let mut accepted: Option<(ConnectionId, kodecs_srt::Connection)> = None;
	let (mut buf, mut events, mut received) = (Vec::new(), [Vec::new(), Vec::new()], Vec::new());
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
			received.extend(std::iter::from_fn(|| connection.poll_recv(now)).map(|(_, payload)| payload));
			while let Some(event) = connection.poll_event() {
				if matches!(event, Event::Closed(_)) {
					listener.remove(*id);
				}
				events[1].push(event);
			}
		}
		while let Some(event) = caller.poll_event() {
			if matches!(event, Event::Connected(_)) {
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
	assert_eq!(received, [Bytes::from_static(b"hello")]);
}

#[test]
fn a_caller_sends_a_listener_a_payload() {
	let mut now = Instant::ZERO;
	let settings = || ConnInitSettings::try_from(SocketOptions::default()).unwrap();
	let mut rng = StdRng::seed_from_u64(0);
	let mut listener = MultiplexListener::new(now, LISTENER.into(), settings(), &mut rng);
	let local = SocketAddr::from(CALLER).ip();
	let (mut caller_ind, induction) = Connect::new(
		LISTENER.into(),
		local,
		settings(),
		Some("live".parse().unwrap()),
		&mut rng,
	)
	.start();

	// Induction phase: send induction until the listener answers with HSv5.
	let (replies, opened) = listen(&mut listener, now, [wire(&induction.0)]);
	assert!(opened.is_none());
	let mut conclusion = None;
	for reply in replies {
		match caller_ind.handle_packet(Ok((reply, LISTENER.into())), now) {
			InductionStep::Concluding(next, (packet, _)) => {
				conclusion = Some((next, packet));
				break;
			}
			InductionStep::Pending(next) => caller_ind = next,
			step => panic!("unexpected {step:?}"),
		}
	}
	let (mut caller_conc, packet) = conclusion.expect("the caller advanced to conclusion");

	// Conclusion phase: send conclusion until both sides open.
	let (replies, accepted) = listen(&mut listener, now, [wire(&packet)]);
	let mut called = None;
	for reply in replies {
		match caller_conc.handle_packet(Ok((reply, LISTENER.into())), now) {
			ConclusionStep::Connected(connection) => {
				called = Some(connection);
				break;
			}
			ConclusionStep::Pending(next) => caller_conc = next,
			step => panic!("unexpected {step:?}"),
		}
	}
	let called = called.expect("the caller connected");
	let accepted = accepted.expect("the listener accepted");
	assert_eq!(accepted.settings.stream_id.as_deref(), Some("live"));
	let latency = called.settings.send_tsbpd_latency;
	assert_eq!(latency, accepted.settings.recv_tsbpd_latency);

	let (mut caller, mut receiver) = (DuplexConnection::new(called), DuplexConnection::new(accepted));
	let sent = now;
	caller.handle_data_input(now, Some((sent, Bytes::from_static(b"hello"))));
	let released = loop {
		assert!(now < sent.saturating_add(10 * latency), "the payload never arrived");
		caller.check_timers(now);
		receiver.check_timers(now);
		pump(now, &mut caller, CALLER.into(), &mut receiver);
		pump(now, &mut receiver, LISTENER.into(), &mut caller);
		if let Some(released) = receiver.next_data(now) {
			break released;
		}
		now = now.saturating_add(STEP);
	};
	assert_eq!(released.1, Bytes::from_static(b"hello"));
	// TSBPD holds it for the latency the handshake settled on.
	assert!(now >= sent.saturating_add(latency));
}
