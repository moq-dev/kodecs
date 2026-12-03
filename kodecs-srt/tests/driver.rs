//! A driver written against the public API alone: a caller dials a listener, which accepts its
//! stream id, and a payload crosses the connection they open. Every packet goes through
//! [`Packet::serialize`] and [`Packet::parse`], as it would across a socket.

use std::{collections::VecDeque, net::SocketAddr, time::Duration};

use bytes::Bytes;
use kodecs_srt::{
	Instant,
	caller::{Connect, ConnectionResult},
	connection::{Connection, DuplexConnection},
	listener::{AccessControlResponse, Action, Input, MultiplexListener, NextInputContext},
	options::SocketOptions,
	packet::Packet,
	settings::ConnInitSettings,
};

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

#[test]
fn a_caller_sends_a_listener_a_payload() {
	let mut now = Instant::ZERO;
	let settings = || ConnInitSettings::try_from(SocketOptions::default()).unwrap();
	let mut listener = MultiplexListener::new(now, LISTENER.into(), settings());
	let local = SocketAddr::from(CALLER).ip();
	let mut connect = Connect::new(LISTENER.into(), local, settings(), Some("live".parse().unwrap()));

	let mut to_listener = VecDeque::new();
	let mut result = connect.handle_tick(now);
	let (mut called, mut accepted) = (None, None);
	for _ in 0..10 {
		match result {
			ConnectionResult::SendPacket((packet, _)) => to_listener.push_back(wire(&packet)),
			ConnectionResult::Connected(packet, connection) => {
				to_listener.extend(packet.map(|(packet, _)| wire(&packet)));
				called = Some(connection);
			}
			ConnectionResult::NoAction => {}
			result => panic!("unexpected {result:?}"),
		}
		let (replies, opened) = listen(&mut listener, now, to_listener.drain(..));
		accepted = accepted.or(opened);
		if called.is_some() && accepted.is_some() {
			break;
		}
		result = ConnectionResult::NoAction;
		for reply in replies {
			let next = connect.handle_packet(Ok((reply, LISTENER.into())), now);
			if !matches!(next, ConnectionResult::NoAction) {
				result = next;
			}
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
