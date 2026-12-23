use assert_matches::assert_matches;
use proptest::{prelude::*, sample::Index};
use std::{
	net::{IpAddr, Ipv4Addr},
	time::Duration,
};

use crate::options::{KeySize, PacketCount, PacketSize, SrtVersion};
use crate::settings::{CipherSettings, KeySettings, MediaDirection};

use super::*;

thread_local! {
	/// How many callers' deadlines this thread's listeners looked at.
	pub(super) static VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn conn_addr() -> SocketAddr {
	SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)), 8765)
}

fn start() -> Instant {
	Instant::ZERO
}

fn listener() -> MultiplexListener {
	MultiplexListener::new(
		start(),
		"127.0.0.1:2000".parse().unwrap(),
		ConnInitSettings::default(),
		&mut <rand::rngs::StdRng as rand::SeedableRng>::seed_from_u64(3),
	)
}

fn test_induction() -> HandshakeControlInfo {
	HandshakeControlInfo {
		init_seq_num: SeqNumber(12),
		max_segment_size: PacketSize(1316),
		max_flow_size: PacketCount(256_000),
		shake_type: ShakeType::Induction,
		socket_id: SocketId(15),
		syn_cookie: 0,
		peer_addr: IpAddr::from([127, 0, 0, 1]),
		info: HandshakeVsInfo::V4(SocketType::Datagram),
	}
}

fn test_conclusion(syn_cookie: i32) -> HandshakeControlInfo {
	HandshakeControlInfo {
		init_seq_num: SeqNumber(12),
		max_segment_size: PacketSize(1316),
		max_flow_size: PacketCount(256_000),
		shake_type: ShakeType::Conclusion,
		socket_id: SocketId(15),
		syn_cookie,
		peer_addr: IpAddr::from([127, 0, 0, 1]),
		info: HandshakeVsInfo::V5(HsV5Info {
			key_size: KeySize::Unspecified,
			ext_km: None,
			ext_hs: Some(SrtControlPacket::HandshakeRequest(SrtHandshake {
				version: SrtVersion::CURRENT,
				flags: SrtShakeFlags::SUPPORTED,
				send_latency: Duration::from_secs(1),
				recv_latency: Duration::from_secs(2),
			})),
			sid: None,
			unsupported: None,
		}),
	}
}

/// How many sessions the listener holds.
fn live(listener: &MultiplexListener) -> usize {
	let slots = listener.callers.values().flat_map(|address| &address.slots);
	slots.filter(|slot| matches!(slot, Slot::Live(_))).count()
}

/// When each caller the listener retired stops being remembered.
fn retired(listener: &MultiplexListener) -> Vec<Instant> {
	let slots = listener.callers.values().flat_map(|address| &address.slots);
	slots
		.filter_map(|slot| match slot {
			Slot::Retired { until, .. } => Some(*until),
			Slot::Live(_) => None,
		})
		.collect()
}

fn session_id() -> SessionId {
	SessionId(conn_addr(), 0)
}

fn build_hs_pack(i: HandshakeControlInfo) -> Packet {
	Packet::Control(ControlPacket {
		timestamp: TimeStamp::from_micros(0),
		dest_sockid: SocketId(0),
		control_type: ControlTypes::Handshake(i),
	})
}

fn packet(listener: &mut MultiplexListener, now: Instant, packet: Packet) -> Action<'_> {
	listener.handle_input(now, Input::Packet(Ok((packet, conn_addr()))))
}

/// Send an induction at `now` and return the cookie the listener answers with.
fn induce(listener: &mut MultiplexListener, now: Instant) -> i32 {
	let hs = test_induction();
	induce_as(listener, now, (hs.socket_id, hs.init_seq_num))
}

/// Send an induction from caller `caller` and return the cookie it is answered with.
fn induce_as(listener: &mut MultiplexListener, now: Instant, caller: Caller) -> i32 {
	let induction = HandshakeControlInfo {
		socket_id: caller.0,
		init_seq_num: caller.1,
		..test_induction()
	};
	let action = packet(listener, now, build_hs_pack(induction));
	let Action::SendPacket((
		Packet::Control(ControlPacket {
			control_type: ControlTypes::Handshake(shake),
			..
		}),
		_,
	)) = action
	else {
		panic!("an induction is answered, got {action:?}");
	};
	shake.syn_cookie
}

#[test]
fn connect() {
	let mut listener = listener();

	let cookie = induce(&mut listener, start());
	assert!(listener.callers.is_empty(), "an induction keeps no state");

	let action = packet(&mut listener, start(), build_hs_pack(test_conclusion(cookie)));
	assert_matches!(action, Action::RequestAccess(_, _));

	let action = listener.handle_input(
		start(),
		Input::AccessResponse(Some((session_id(), AccessControlResponse::Accepted(None)))),
	);
	assert_matches!(action, Action::OpenConnection(_, _));

	use crate::listener::ResultOf::*;

	let action = listener.handle_input(start(), Input::Success(OpenConnection(session_id())));
	assert_matches!(action, Action::WaitForInput);

	let action = packet(&mut listener, start(), build_hs_pack(test_conclusion(cookie)));
	assert_matches!(action, Action::DelegatePacket(_, _));
}

#[test]
fn failed_listener_actions_allow_a_new_handshake() {
	let now = start();
	let mut listener = listener();
	let cookie = induce(&mut listener, now);
	let conclusion = build_hs_pack(test_conclusion(cookie));
	let request = packet(&mut listener, now, conclusion.clone());
	let failed = NextInputContext::for_action(&request).input_from(Err::<(), _>(()));
	assert_eq!(listener.handle_input(now, failed), Action::WaitForInput);
	assert_matches!(
		packet(&mut listener, now, conclusion.clone()),
		Action::RequestAccess(_, _)
	);
	let open = listener.handle_input(
		now,
		Input::AccessResponse(Some((SessionId(conn_addr(), 1), AccessControlResponse::Accepted(None)))),
	);
	let failed = NextInputContext::for_action(&open).input_from(Err::<(), _>(()));
	let drop = listener.handle_input(now, failed);
	assert_matches!(drop, Action::DropConnection(_));
	let done = NextInputContext::for_action(&drop).input_from(Ok::<(), ()>(()));
	assert_eq!(listener.handle_input(now, done), Action::WaitForInput);
	assert_matches!(packet(&mut listener, now, conclusion), Action::RequestAccess(_, _));
}

#[test]
fn reject() {
	let mut listener = listener();

	let cookie = induce(&mut listener, start());
	let action = packet(&mut listener, start(), build_hs_pack(test_conclusion(cookie)));
	assert_matches!(action, Action::RequestAccess(_, _));

	let action = listener.handle_input(
		start(),
		Input::AccessResponse(Some((
			session_id(),
			AccessControlResponse::Rejected(RejectReason::User(100)),
		))),
	);
	assert_matches!(
		action,
		Action::RejectConnection(_, RejectReason::User(100), (Packet::Control(_), _))
	);

	let action = packet(&mut listener, start(), build_hs_pack(test_conclusion(cookie)));
	assert_matches!(
		action,
		Action::RejectConnection(_, RejectReason::User(100), (Packet::Control(_), _))
	);

	let action = listener.handle_input(start(), Input::Success(ResultOf::RejectConnection(session_id())));
	assert_eq!(action, Action::WaitForInput);
}

/// A caller sending keys to a listener without a passphrase is refused as `UNSECURE`, and its
/// retried conclusion gets the same reason.
#[test]
fn keys_without_a_passphrase_are_rejected_as_unsecure() {
	let mut listener = listener();
	let cookie = induce(&mut listener, start());
	let key_material = CipherSettings::new_random(
		&KeySettings {
			direction: MediaDirection::Send,
			key_size: KeySize::AES128,
			passphrase: "passphrase1".to_string().try_into().unwrap(),
		},
		&Default::default(),
		&mut crate::rng::test_rng(),
	)
	.wrap_keying_material()
	.unwrap();
	let mut conclusion = test_conclusion(cookie);
	let HandshakeVsInfo::V5(info) = &mut conclusion.info else {
		unreachable!("test_conclusion is HSv5")
	};
	info.ext_km = Some(SrtControlPacket::KeyRefreshRequest(Box::new(key_material)));

	let action = packet(&mut listener, start(), build_hs_pack(conclusion.clone()));
	assert_matches!(action, Action::RequestAccess(_, _));
	let unsecure = RejectReason::Core(CoreRejectReason::Unsecure);
	let accepted = Input::AccessResponse(Some((session_id(), AccessControlResponse::Accepted(None))));
	assert_matches!(listener.handle_input(start(), accepted), Action::RejectConnection(_, r, _) if r == unsecure);
	assert_matches!(packet(&mut listener, start(), build_hs_pack(conclusion)), Action::RejectConnection(_, r, _) if r == unsecure);
}

/// A conclusion opens a session only by echoing a cookie the listener minted for its
/// address, in its bucket or the one before.
#[test]
fn a_conclusion_needs_a_fresh_cookie() {
	let mut listener = listener();
	let cookie = induce(&mut listener, start());

	let action = packet(
		&mut listener,
		start(),
		build_hs_pack(test_conclusion(cookie.wrapping_add(1))),
	);
	assert_eq!(action, Action::WaitForInput);
	assert!(listener.callers.is_empty());

	// Two buckets on, the cookie is stale.
	let stale = start().saturating_add(2 * COOKIE_BUCKET);
	let action = packet(&mut listener, stale, build_hs_pack(test_conclusion(cookie)));
	assert_eq!(action, Action::WaitForInput);
	assert!(listener.callers.is_empty());

	// One bucket on, it still counts.
	let late = start().saturating_add(COOKIE_BUCKET);
	let action = packet(&mut listener, late, build_hs_pack(test_conclusion(cookie)));
	assert_matches!(action, Action::RequestAccess(_, _));
}

/// Packets from an address without a session that can't start one leave no state behind.
#[test]
fn unsolicited_packets_keep_no_state() {
	let mut listener = listener();

	let keepalive = Packet::Control(ControlPacket {
		timestamp: TimeStamp::from_micros(0),
		dest_sockid: SocketId(6),
		control_type: ControlTypes::KeepAlive,
	});
	assert_eq!(packet(&mut listener, start(), keepalive), Action::WaitForInput);
	assert!(listener.callers.is_empty());
	let response = induction_response(
		&listener.settings,
		listener.socket_id,
		TimeStamp::MIN,
		test_induction(),
		1,
	);
	assert_eq!(packet(&mut listener, start(), response), Action::WaitForInput);
	assert_eq!(listener.stats.rx_unsolicited, 2);
}

/// A verdict that arrives once its address's session is open is ignored.
#[test]
fn a_late_verdict_for_an_open_session_is_ignored() {
	let mut listener = listener();
	let cookie = induce(&mut listener, start());
	packet(&mut listener, start(), build_hs_pack(test_conclusion(cookie)));
	let accepted = Input::AccessResponse(Some((session_id(), AccessControlResponse::Accepted(None))));
	let action = listener.handle_input(start(), accepted);
	assert_matches!(action, Action::OpenConnection(_, _));
	listener.handle_input(start(), Input::Success(ResultOf::OpenConnection(session_id())));

	for late in [
		AccessControlResponse::Accepted(None),
		AccessControlResponse::Rejected(RejectReason::User(100)),
		AccessControlResponse::Dropped,
	] {
		let action = listener.handle_input(start(), Input::AccessResponse(Some((session_id(), late))));
		assert_eq!(action, Action::WaitForInput);
	}
	let action = packet(&mut listener, start(), build_hs_pack(test_conclusion(cookie)));
	assert_matches!(action, Action::DelegatePacket(_, _));
}

/// A conclusion from a restarted caller, on a fresh cookie, opens a session for it.
fn restart(listener: &mut MultiplexListener, now: Instant) -> Action<'_> {
	let cookie = induce_as(listener, now, (SocketId(16), SeqNumber(40)));
	let restart = HandshakeControlInfo {
		socket_id: SocketId(16),
		init_seq_num: SeqNumber(40),
		..test_conclusion(cookie)
	};
	packet(listener, now, build_hs_pack(restart))
}

/// Accept `id`'s access request and report its connection installed.
fn open(listener: &mut MultiplexListener, now: Instant, id: SessionId) {
	let action = listener.handle_input(
		now,
		Input::AccessResponse(Some((id, AccessControlResponse::Accepted(None)))),
	);
	assert_matches!(action, Action::OpenConnection(opened, _) if opened == id);
	listener.handle_input(now, Input::Success(ResultOf::OpenConnection(id)));
}

#[test]
fn a_restarted_caller_can_connect_before_the_previous_route_expires() {
	let now = start();
	let mut listener = listener();
	let cookie = induce(&mut listener, now);
	let first = build_hs_pack(test_conclusion(cookie));
	let Action::RequestAccess(old, _) = packet(&mut listener, now, first.clone()) else {
		panic!("first connection")
	};
	open(&mut listener, now, old);
	let Action::RequestAccess(new, request) = restart(&mut listener, now) else {
		panic!("new connection")
	};
	assert_ne!(new, old);
	assert_ne!(request.local_socket_id, listener.socket_id);
	// A late copy of the first caller's conclusion reaches its own session, not the restart's.
	assert_matches!(packet(&mut listener, now, first.clone()), Action::DelegatePacket(id, _) if id == old);
	open(&mut listener, now, new);
	// Each caller's packets reach its own connection until the first one idles out.
	let keepalive = |dest_sockid| {
		Packet::Control(ControlPacket {
			timestamp: TimeStamp::from_micros(0),
			dest_sockid,
			control_type: ControlTypes::KeepAlive,
		})
	};
	let sockets: Vec<_> = listener.callers[&conn_addr()]
		.slots
		.iter()
		.map(|slot| match slot {
			Slot::Live(session) => (session.id, session.local_sockid),
			Slot::Retired { .. } => panic!("both sessions are open"),
		})
		.collect();
	assert_eq!(sockets.iter().map(|(id, _)| *id).collect::<Vec<_>>(), [old, new]);
	for (id, sockid) in sockets {
		assert_matches!(packet(&mut listener, now, keepalive(sockid)), Action::DelegatePacket(i, _) if i == id);
	}

	// A third caller waits until the first one's session ends and its cookies expire, so the
	// address never holds more than two callers, and the first caller's late conclusion can't
	// open a session once its own ended.
	let third = |listener: &mut MultiplexListener, now| {
		let cookie = induce_as(listener, now, (SocketId(17), SeqNumber(80)));
		build_hs_pack(HandshakeControlInfo {
			socket_id: SocketId(17),
			init_seq_num: SeqNumber(80),
			..test_conclusion(cookie)
		})
	};
	let refused = third(&mut listener, now);
	assert_eq!(packet(&mut listener, now, refused), Action::WaitForInput);
	let idle = now.saturating_add(listener.settings.peer_idle_timeout);
	listener.handle_input(idle, Input::Timer);
	assert_eq!(retired(&listener).len(), 2);
	let refused = third(&mut listener, idle);
	assert_eq!(packet(&mut listener, idle, refused), Action::WaitForInput);
	assert_eq!(packet(&mut listener, idle, first.clone()), Action::WaitForInput);
	listener.assert_bounded(idle);
	let later = now.saturating_add(2 * COOKIE_BUCKET);
	let admitted = third(&mut listener, later);
	assert_matches!(packet(&mut listener, later, admitted), Action::RequestAccess(..));
	assert_eq!(packet(&mut listener, later, first), Action::WaitForInput);
	listener.assert_bounded(later);
}

/// Callers that conclude and are refused, each under a new identity from one address, cost that
/// address no more memory than [`CALLERS_PER_ADDRESS`], however many there are.
#[test]
fn refused_callers_from_one_address_stay_bounded() {
	let now = start();
	let mut listener = listener();
	let mut admitted = 0;
	for n in 0..100 {
		let caller = (SocketId(100 + n), SeqNumber(n));
		let cookie = induce_as(&mut listener, now, caller);
		let conclusion = HandshakeControlInfo {
			socket_id: caller.0,
			init_seq_num: caller.1,
			..test_conclusion(cookie)
		};
		if let Action::RequestAccess(id, _) = packet(&mut listener, now, build_hs_pack(conclusion)) {
			admitted += 1;
			let action = listener.handle_input(
				now,
				Input::AccessResponse(Some((
					id,
					AccessControlResponse::Rejected(crate::access::ServerRejectReason::Forbidden.into()),
				))),
			);
			assert_matches!(action, Action::RejectConnection(..));
		}
		listener.assert_bounded(now);
	}
	assert_eq!(admitted, CALLERS_PER_ADDRESS);
	assert_eq!(live(&listener), CALLERS_PER_ADDRESS);
}

/// However many callers are refused, the listener remembers the last `max_refused` and nobody
/// else goes without: callers waiting, opened, or retired since stay, and one whose refusal is
/// forgotten is asked about again.
#[test]
fn refusals_are_forgotten_oldest_first() {
	const LIMIT: usize = 4;
	let refuse = || AccessControlResponse::Rejected(RejectReason::User(100));
	let mut listener = MultiplexListener {
		max_refused: LIMIT,
		..listener()
	};
	let mut now = start();
	let caller = (SocketId(2), SeqNumber(2));

	let (Some(retired), _) = dial(&mut listener, now, 1, caller) else {
		panic!("connection")
	};
	verdict(&mut listener, now, retired, AccessControlResponse::Accepted(None));
	now = now.saturating_add(listener.settings.peer_idle_timeout);
	listener.handle_input(now, Input::Timer);
	let (Some(open), _) = dial(&mut listener, now, 2, caller) else {
		panic!("connection")
	};
	verdict(&mut listener, now, open, AccessControlResponse::Accepted(None));
	let (Some(waiting), _) = dial(&mut listener, now, 3, caller) else {
		panic!("connection")
	};
	let keep = remembered(&listener);
	assert_eq!(keep.len(), 3);

	let mut conclusions = Vec::new();
	for port in 1000..1100 {
		// Every third caller is refused before the driver is asked about it.
		let unsupported = (port % 3 == 0).then_some(Unsupported::Filter);
		let (id, conclusion) = dial_as(&mut listener, now, port, caller, unsupported);
		assert_eq!(id.is_none(), unsupported.is_some());
		if let Some(id) = id {
			verdict(&mut listener, now, id, refuse());
		}
		conclusions.push((conclusion, SocketAddr::new(conn_addr().ip(), port)));
		listener.assert_bounded(now);
	}
	let mut everyone = remembered(&listener);
	everyone.retain(|from, _| !keep.contains_key(from));
	let last: Vec<_> = conclusions[100 - LIMIT..].iter().map(|(_, from)| *from).collect();
	assert_eq!(everyone.into_keys().collect::<Vec<_>>(), last);
	for (from, callers) in &keep {
		assert_eq!(remembered(&listener).get(from), Some(callers));
	}

	// The newest is refused again unasked. The oldest is asked about, and may be let in.
	let newest = Input::Packet(Ok(conclusions[99].clone()));
	assert_matches!(listener.handle_input(now, newest), Action::RejectConnection(..));
	let Action::RequestAccess(id, _) = listener.handle_input(now, Input::Packet(Ok(conclusions[0].clone()))) else {
		panic!("asked again")
	};
	let opened = listener.handle_input(
		now,
		Input::AccessResponse(Some((id, AccessControlResponse::Accepted(None)))),
	);
	assert_matches!(opened, Action::OpenConnection(..));
	verdict(&mut listener, now, waiting, AccessControlResponse::Accepted(None));
	assert_eq!(listener.stats.cx_opened, 3);
}

/// A conclusion from before version 5 echoing a valid cookie opens no session: the driver would
/// never be asked about one, so nothing could refuse it.
#[test]
fn an_older_version_keeps_no_state() {
	let mut listener = listener();
	let cookie = induce(&mut listener, start());
	let conclusion = HandshakeControlInfo {
		info: HandshakeVsInfo::V4(SocketType::Datagram),
		..test_conclusion(cookie)
	};
	assert_eq!(
		packet(&mut listener, start(), build_hs_pack(conclusion)),
		Action::WaitForInput
	);
	assert!(listener.callers.is_empty());
	assert_eq!(listener.stats.rx_unsolicited, 1);

	// The same caller can still conclude with the version it was offered.
	let conclusion = build_hs_pack(test_conclusion(cookie));
	assert_matches!(packet(&mut listener, start(), conclusion), Action::RequestAccess(..));
}

/// A restart's cookie doesn't depend on the session it replaces, so it still opens a session
/// when that session expires between the restart's induction and its conclusion.
#[test]
fn a_restart_survives_the_previous_route_expiring() {
	let now = start();
	let mut listener = listener();
	let cookie = induce(&mut listener, now);
	let Action::RequestAccess(old, _) = packet(&mut listener, now, build_hs_pack(test_conclusion(cookie))) else {
		panic!("first connection")
	};
	open(&mut listener, now, old);
	let expiry = now.saturating_add(listener.settings.peer_idle_timeout);
	let cookie = induce_as(
		&mut listener,
		expiry.saturating_sub(Duration::from_millis(1)),
		(SocketId(16), SeqNumber(40)),
	);
	let restart = HandshakeControlInfo {
		socket_id: SocketId(16),
		init_seq_num: SeqNumber(40),
		..test_conclusion(cookie)
	};
	assert_matches!(packet(&mut listener, expiry, build_hs_pack(restart)), Action::RequestAccess(new, _) if new != old);
}

/// A caller that retransmits its induction after its session opened gets the same cookie, so
/// its conclusion reaches that session instead of replacing it.
#[test]
fn a_duplicate_induction_does_not_replace_the_session() {
	let now = start();
	let mut listener = listener();
	let cookie = induce(&mut listener, now);
	let Action::RequestAccess(id, _) = packet(&mut listener, now, build_hs_pack(test_conclusion(cookie))) else {
		panic!("connection")
	};
	open(&mut listener, now, id);
	assert_eq!(induce(&mut listener, now), cookie);
	assert_matches!(
		packet(&mut listener, now, build_hs_pack(test_conclusion(cookie))),
		Action::DelegatePacket(i, _) if i == id
	);
}

/// An opened session's conclusion, replayed after the session expires but while its cookie
/// is still accepted, opens nothing.
#[test]
fn an_expired_session_is_not_reopened_by_its_conclusion() {
	let now = start();
	let mut listener = listener();
	let cookie = induce(&mut listener, now);
	let conclusion = build_hs_pack(test_conclusion(cookie));
	let Action::RequestAccess(id, _) = packet(&mut listener, now, conclusion.clone()) else {
		panic!("connection")
	};
	open(&mut listener, now, id);
	let expiry = now.saturating_add(listener.settings.peer_idle_timeout);
	listener.handle_input(expiry, Input::Timer);
	assert_eq!(live(&listener), 0);
	assert_eq!(packet(&mut listener, expiry, conclusion), Action::WaitForInput);
	let past = now.saturating_add(COOKIE_BUCKET.saturating_mul(2));
	listener.handle_input(past, Input::Timer);
	assert!(
		listener.callers.is_empty(),
		"forgotten once the cookie is refused anyway"
	);
}

/// Each session answers to its own socket id, so the listener's id, which any induction
/// reveals, reaches no open connection.
#[test]
fn a_session_answers_only_to_its_own_socket_id() {
	let now = start();
	let mut listener = listener();
	let cookie = induce(&mut listener, now);
	packet(&mut listener, now, build_hs_pack(test_conclusion(cookie)));
	let Action::OpenConnection(id, opened) = listener.handle_input(
		now,
		Input::AccessResponse(Some((session_id(), AccessControlResponse::Accepted(None)))),
	) else {
		panic!("open");
	};
	let local = opened.1.settings.local_sockid;
	assert_ne!(local, listener.socket_id);
	listener.handle_input(now, Input::Success(ResultOf::OpenConnection(id)));
	let shutdown = |dest_sockid| {
		Packet::Control(ControlPacket {
			timestamp: TimeStamp::from_micros(0),
			dest_sockid,
			control_type: ControlTypes::Shutdown,
		})
	};
	let spoofed = shutdown(listener.socket_id);
	assert_eq!(packet(&mut listener, now, spoofed), Action::WaitForInput);
	assert_matches!(packet(&mut listener, now, shutdown(local)), Action::DelegatePacket(i, _) if i == id);
}

/// The handshake response advertises the latency both sides settle on, which is the one the
/// connection runs with.
#[test]
fn the_response_advertises_the_negotiated_latency() {
	let now = start();
	let mut listener = listener();
	assert!(listener.settings.recv_latency < Duration::from_secs(1));
	assert!(listener.settings.send_latency < Duration::from_secs(2));
	let cookie = induce(&mut listener, now);
	packet(&mut listener, now, build_hs_pack(test_conclusion(cookie)));
	let Action::OpenConnection(_, opened) = listener.handle_input(
		now,
		Input::AccessResponse(Some((session_id(), AccessControlResponse::Accepted(None)))),
	) else {
		panic!("open");
	};
	let (Some((Packet::Control(response), _)), connection) = *opened else {
		panic!("a response");
	};
	let ControlTypes::Handshake(HandshakeControlInfo {
		info: HandshakeVsInfo::V5(HsV5Info {
			ext_hs: Some(SrtControlPacket::HandshakeResponse(hs)),
			..
		}),
		..
	}) = response.control_type
	else {
		panic!("an HSRSP");
	};
	// The caller asked to send with 1 s and receive with 2 s.
	assert_eq!(hs.recv_latency, Duration::from_secs(1));
	assert_eq!(hs.send_latency, Duration::from_secs(2));
	assert_eq!(connection.settings.rtt, Duration::from_millis(100));
	assert_eq!(connection.settings.recv_tsbpd_latency, hs.recv_latency);
	assert_eq!(connection.settings.send_tsbpd_latency, hs.send_latency);
}

#[test]
fn successive_sessions_at_one_address_have_independent_handles() {
	let mut listener = listener();
	let cookie = induce(&mut listener, start());
	let conclusion = build_hs_pack(test_conclusion(cookie));
	let Action::RequestAccess(old, _) = packet(&mut listener, start(), conclusion.clone()) else {
		panic!("first session");
	};
	let deadline = start().saturating_add(listener.settings.peer_idle_timeout);
	let Action::RequestAccess(current, _) = packet(&mut listener, deadline, conclusion) else {
		panic!("new session");
	};
	assert_ne!(old, current);
	for input in [
		Input::AccessResponse(Some((old, AccessControlResponse::Accepted(None)))),
		Input::Success(ResultOf::OpenConnection(old)),
		Input::Failure(ResultOf::RequestAccess(old)),
		Input::Success(ResultOf::DropConnection(old)),
	] {
		assert_eq!(listener.handle_input(deadline, input), Action::WaitForInput);
	}
	assert_matches!(listener.handle_input(deadline, Input::AccessResponse(Some((current, AccessControlResponse::Accepted(None))))), Action::OpenConnection(id, _) if id == current);
}

/// A session whose peer goes silent for the idle timeout is dropped, in any state.
#[test]
fn silent_sessions_expire() {
	let mut listener = listener();
	let cookie = induce(&mut listener, start());
	packet(&mut listener, start(), build_hs_pack(test_conclusion(cookie)));
	assert_eq!(live(&listener), 1);

	let timeout = listener.settings.peer_idle_timeout;
	listener.handle_input(start().saturating_add(timeout / 2), Input::Timer);
	assert_eq!(live(&listener), 1, "still within the timeout");

	listener.handle_input(start().saturating_add(timeout), Input::Timer);
	assert!(listener.callers.is_empty());
}

/// A driver that sleeps until `next_timer` wakes exactly when a session idles out and when its
/// retired caller's cookies expire, and never sooner than something is due.
#[test]
fn next_timer_wakes_for_each_expiry() {
	let mut now = start();
	let mut listener = listener();
	let cookie = induce(&mut listener, now);
	let Action::RequestAccess(id, _) = packet(&mut listener, now, build_hs_pack(test_conclusion(cookie))) else {
		panic!("connection")
	};
	open(&mut listener, now, id);
	let expiry = now.saturating_add(listener.settings.peer_idle_timeout);

	let mut wakes = 0;
	while live(&listener) > 0 {
		let next = listener.next_timer(now);
		assert!(next > now, "woke at {now:?} with nothing due");
		now = next;
		listener.handle_input(now, Input::Timer);
		wakes += 1;
	}
	assert_eq!(now, expiry);
	// One statistics report a second until then.
	assert_eq!(wakes, listener.settings.peer_idle_timeout.as_secs());

	let until = retired(&listener).into_iter().min();
	let until = until.expect("the open session's caller is retired");
	while !listener.callers.is_empty() {
		let next = listener.next_timer(now);
		assert!(next > now, "woke at {now:?} with nothing due");
		now = next;
		listener.handle_input(now, Input::Timer);
	}
	assert_eq!(now, until);
}

/// Dial from port `port` as `caller` and return its access request's session, if it gets one,
/// with the conclusion that opened it.
fn dial(listener: &mut MultiplexListener, now: Instant, port: u16, caller: Caller) -> (Option<SessionId>, Packet) {
	dial_as(listener, now, port, caller, None)
}

/// [`dial`], asking for a feature the listener can't serve if `unsupported`.
fn dial_as(
	listener: &mut MultiplexListener,
	now: Instant,
	port: u16,
	caller: Caller,
	unsupported: Option<Unsupported>,
) -> (Option<SessionId>, Packet) {
	let from = SocketAddr::new(conn_addr().ip(), port);
	let shake = |shake| HandshakeControlInfo {
		socket_id: caller.0,
		init_seq_num: caller.1,
		..shake
	};
	let induction = Input::Packet(Ok((build_hs_pack(shake(test_induction())), from)));
	let Action::SendPacket((response, _)) = listener.handle_input(now, induction) else {
		panic!("an induction is answered")
	};
	let Some(ControlTypes::Handshake(response)) = response.control().map(|control| &control.control_type) else {
		panic!("with a handshake")
	};
	let mut conclusion = shake(test_conclusion(response.syn_cookie));
	if let HandshakeVsInfo::V5(info) = &mut conclusion.info {
		info.unsupported = unsupported;
	}
	let conclusion = build_hs_pack(conclusion);
	let id = match listener.handle_input(now, Input::Packet(Ok((conclusion.clone(), from)))) {
		Action::RequestAccess(id, _) => Some(id),
		_ => None,
	};
	(id, conclusion)
}

fn verdict(listener: &mut MultiplexListener, now: Instant, id: SessionId, response: AccessControlResponse) {
	let action = listener.handle_input(now, Input::AccessResponse(Some((id, response))));
	if !matches!(action, Action::WaitForInput) {
		let done = NextInputContext::for_action(&action).input_from(Ok::<(), ()>(()));
		listener.handle_input(now, done);
	}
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
	let refused = || AccessControlResponse::Rejected(RejectReason::User(100));
	let mut costs = Vec::new();
	for count in [100, 3000] {
		let mut listener = listener();
		let mut now = start();
		let (Some(open), conclusion) = dial(&mut listener, now, 1, (SocketId(1), SeqNumber(1))) else {
			panic!("connection")
		};
		verdict(&mut listener, now, open, AccessControlResponse::Accepted(None));

		// Each caller sends an induction and a conclusion, is refused, idles out, and is forgotten.
		let mut events = 0;
		let total = visits(|| {
			for n in 0..count {
				now = now.saturating_add(Duration::from_millis(1));
				let (id, _) = dial(&mut listener, now, 1000 + n, (SocketId(2), SeqNumber(2)));
				verdict(&mut listener, now, id.expect("a new caller"), refused());
				if listener.next_timer(now) == now {
					listener.handle_input(now, Input::Timer);
				}
				assert!(listener.next_timer(now) > now);
			}
			events += 8 * usize::from(count);
		});
		assert_eq!(live(&listener), 1 + usize::from(count));

		let packet = Input::Packet(Ok((conclusion, open.0)));
		let datagram = visits(|| assert_matches!(listener.handle_input(now, packet), Action::DelegatePacket(..)));
		let next = visits(|| assert!(listener.next_timer(now) > now));
		let wake = visits(|| {
			listener.handle_input(now, Input::Timer);
		});
		costs.push((datagram, next, wake));

		let expiry = visits(|| {
			while !listener.callers.is_empty() {
				let next = listener.next_timer(now);
				assert!(next > now, "woke at {now:?} with nothing due");
				now = next;
				listener.handle_input(now, Input::Timer);
			}
		});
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
	/// When a live session's peer was last heard from, and whether it retires once it ends.
	live: Option<(Instant, bool)>,
	/// When its cookies expire.
	until: Instant,
}

type Everyone = std::collections::BTreeMap<SocketAddr, Vec<Remembered>>;

fn remembered(listener: &MultiplexListener) -> Everyone {
	let remember = |slot: &Slot| Remembered {
		generation: slot.generation(),
		caller: slot.caller(),
		live: match slot {
			Slot::Live(session) => {
				let since = session.state.waiting_since().unwrap_or(session.last_seen);
				Some((since, session.state.retires()))
			}
			Slot::Retired { .. } => None,
		},
		until: match slot {
			Slot::Live(session) => session.cookie_expiry,
			Slot::Retired { until, .. } => *until,
		},
	};
	let callers = listener.callers.iter();
	callers
		.map(|(from, address)| (*from, address.slots.iter().map(remember).collect()))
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
	/// The driver fails to ask about a session, or drops its connection: either ends it early.
	Fail(Index),
	Drop(Index),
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
		1 => any::<Index>().prop_map(Op::Fail),
		1 => any::<Index>().prop_map(Op::Drop),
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
		ops in proptest::collection::vec(op(), 1..60),
	) {
		let settings = ConnInitSettings { peer_idle_timeout: idle, ..ConnInitSettings::default() };
		let mut listener = MultiplexListener { settings, max_refused, ..listener() };
		let mut now = start();
		let mut sessions = Vec::new();
		let mut refusals = Vec::new();
		let mut conclusions = Vec::new();
		let wake = |listener: &mut MultiplexListener, now| {
			let expected = scan(remembered(listener), now, idle);
			listener.handle_input(now, Input::Timer);
			prop_assert_eq!(remembered(listener), expected);
			prop_assert!(listener.next_timer(now) > now, "woke at {:?} with nothing due", now);
			listener.assert_bounded(now);
			Ok(())
		};
		for op in ops {
			let before = remembered(&listener);
			let pick = |index: Index| (!sessions.is_empty()).then(|| *index.get(&sessions));
			let mut touched = None;
			let mut ends = false;
			match op {
				Op::Dial(port, caller) => {
					let (id, conclusion) = dial(&mut listener, now, port, (SocketId(caller), SeqNumber(caller)));
					let from = SocketAddr::new(conn_addr().ip(), port);
					sessions.extend(id);
					conclusions.push((conclusion, from));
					touched = Some(from);
				}
				Op::Conclude(index) if !conclusions.is_empty() => {
					let (conclusion, from) = index.get(&conclusions).clone();
					let action = listener.handle_input(now, Input::Packet(Ok((conclusion, from))));
					if let Action::RequestAccess(id, _) = action {
						sessions.push(id);
					}
					touched = Some(from);
				}
				Op::Accept(index) => if let Some(id) = pick(index) {
					verdict(&mut listener, now, id, AccessControlResponse::Accepted(None));
					touched = Some(id.0);
				},
				Op::Refuse(index) => if let Some(id) = pick(index) {
					if listener.session(id, now).is_some_and(|session| session.state.is_pending()) {
						refusals.push(id);
					}
					verdict(&mut listener, now, id, AccessControlResponse::Rejected(RejectReason::User(100)));
					touched = Some(id.0);
				},
				Op::Fail(index) => if let Some(id) = pick(index) {
					listener.handle_input(now, Input::Failure(ResultOf::RequestAccess(id)));
					(touched, ends) = (Some(id.0), true);
				},
				Op::Drop(index) => if let Some(id) = pick(index) {
					listener.handle_input(now, Input::Success(ResultOf::DropConnection(id)));
					(touched, ends) = (Some(id.0), true);
				},
				Op::Conclude(_) => {}
				Op::Wait(time) => {
					let until = now.saturating_add(time);
					while listener.next_timer(now) <= until {
						now = listener.next_timer(now);
						wake(&mut listener, now)?;
					}
					now = until;
				}
				Op::Stall(time) => now = now.saturating_add(time),
				Op::Wake => wake(&mut listener, now)?,
			}
			listener.assert_armed();
			let after = remembered(&listener);
			let forgotten = &refusals[..refusals.len().saturating_sub(max_refused)];
			let forget = |mut everyone: Everyone| {
				everyone.retain(|from, callers| {
					callers.retain(|caller| !forgotten.contains(&SessionId(*from, caller.generation)));
					!callers.is_empty()
				});
				everyone
			};
			prop_assert_eq!(&after, &forget(after.clone()), "remembers a refusal past the limit");
			let before = forget(before);
			if let Some(due) = earliest(&after, idle) {
				prop_assert!(listener.next_timer(now) <= due.max(now), "sleeps past {:?}", due);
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
				let left = callers(&scan(before, now, idle));
				prop_assert!(ends || callers(&after).starts_with(&left), "{:?} lost one of {:?}", touched, left);
			}
		}
	}
}
