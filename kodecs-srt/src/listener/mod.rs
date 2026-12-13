mod input;
mod session;
mod statistics;

use std::{collections::HashMap, fmt::Debug, net::SocketAddr, time::Duration};

use hmac::{Hmac, KeyInit, Mac};
use rand::CryptoRng;
use sha1::Sha1;
use zeroize::Zeroizing;

use crate::Instant;

use crate::{
	packet::*,
	protocol::{
		pending_connection::listen::{Listen, induction_response},
		time::Timer,
	},
	rng::Rng,
	settings::ConnInitSettings,
};

use session::*;

pub use input::*;
pub use statistics::*;

/// How long a SYN cookie stays valid: the bucket it was minted in and the next one.
const COOKIE_BUCKET: Duration = Duration::from_secs(60);

/// The callers one address can hold memory for: its live session, which retires once it ends,
/// plus the retired caller of the session it replaced. A conclusion that would need more waits
/// for the oldest retired caller's cookies to expire, at most two cookie buckets.
const CALLERS_PER_ADDRESS: usize = 2;

/// Accepts many SRT callers on one socket, demultiplexing them by remote address.
///
/// Inductions are answered statelessly with a keyed SYN cookie, so a session exists only for
/// a caller that proved it receives at its address by echoing the cookie in its conclusion.
/// Every session is dropped once its peer has been silent for the peer idle timeout, so the
/// session table is bounded by the callers that answer, not by the packets anyone sends.
///
/// A caller restarting from an address that still has a session replaces it. The driver keeps
/// the replaced connection, whose packets no longer reach it, until it closes on its own idle
/// timeout.
#[derive(Debug)]
pub struct MultiplexListener {
	start_time: Instant,
	local_address: SocketAddr,
	settings: ConnInitSettings,
	/// The socket id induction responses carry.
	socket_id: SocketId,
	/// Draws each session's socket id and keys.
	rng: Rng,
	/// The HMAC key SYN cookies are minted with, random per listener.
	cookie_key: Zeroizing<[u8; 20]>,
	sessions: HashMap<SocketAddr, Session>,
	/// The callers of ended or replaced sessions at each address, each until its cookie
	/// expires, so a late copy of a conclusion can't open its session again or displace a
	/// newer one. With the address's session, at most [`CALLERS_PER_ADDRESS`].
	retired: HashMap<SocketAddr, Vec<(Caller, Instant)>>,
	next_generation: u64,
	stats: ListenerStatistics,
	stats_timer: Timer,
}

/// A caller's handshake identity: its socket id and initial sequence number.
type Caller = (SocketId, SeqNumber);

#[derive(Debug)]
struct Session {
	local_sockid: SocketId,
	caller: Caller,
	cookie: i32,
	/// When the cookie this session was opened with stops being accepted.
	cookie_expiry: Instant,
	id: SessionId,
	state: SessionState,
	/// When the peer last sent a packet.
	last_seen: Instant,
}

impl MultiplexListener {
	/// A listener drawing its socket ids, cookie key, and keys from `rng`.
	pub fn new(
		now: Instant,
		local_address: SocketAddr,
		settings: ConnInitSettings,
		rng: &mut (impl CryptoRng + ?Sized),
	) -> Self {
		let mut rng = Rng::from_source(rng);
		Self {
			start_time: now,
			local_address,
			settings,
			socket_id: rng.random(),
			cookie_key: Zeroizing::new(rng.random()),
			rng,
			sessions: Default::default(),
			retired: Default::default(),
			next_generation: 0,
			stats: Default::default(),
			stats_timer: Timer::new(now, Duration::from_secs(1)),
		}
	}

	pub fn handle_input(&mut self, now: Instant, input: Input) -> Action<'_> {
		match input {
			Input::Packet(Ok(packet)) => self.handle_packet(now, packet),
			Input::Packet(Err(error)) => self.handle_packet_receive_error(now, error),
			Input::AccessResponse(Some((session_id, response))) => {
				self.handle_access_control_response(now, session_id, response)
			}
			Input::AccessResponse(None) => Action::Close,
			Input::Timer => self.handle_timer(now),
			Input::Success(result_of) => self.handle_success(now, result_of),
			Input::Failure(result_of) => self.handle_failure(now, result_of),
		}
	}

	fn handle_packet(&mut self, now: Instant, packet: (Packet, SocketAddr)) -> Action<'_> {
		self.stats.rx_packets += 1;
		let from = packet.1;
		self.expire_session(from, now);
		if let Some(session) = self.sessions.get_mut(&from) {
			let handshake = packet.0.control().and_then(|control| match &control.control_type {
				ControlTypes::Handshake(hs) => Some(hs),
				_ => None,
			});
			let retry = handshake.is_some_and(|hs| {
				hs.shake_type == ShakeType::Conclusion
					&& (hs.socket_id, hs.init_seq_num) == session.caller
					&& hs.syn_cookie == session.cookie
			});
			let fresh_handshake =
				handshake.is_some_and(|hs| matches!(hs.shake_type, ShakeType::Induction | ShakeType::Conclusion));
			if retry || !fresh_handshake {
				if retry || packet.0.dest_sockid() == session.local_sockid {
					session.last_seen = now;
					return session.state.handle_packet(now, session.id, packet);
				}
				self.stats.rx_unsolicited += 1;
				return Action::WaitForInput;
			}
		}

		// Without a session, only a handshake means anything: an induction is answered
		// without keeping state, and a conclusion opens a session if it echoes a cookie.
		let (packet, from) = packet;
		let Packet::Control(ControlPacket {
			timestamp,
			dest_sockid,
			control_type: ControlTypes::Handshake(shake),
		}) = packet
		else {
			self.stats.rx_unsolicited += 1;
			return Action::WaitForInput;
		};

		let caller = (shake.socket_id, shake.init_seq_num);
		match shake.shake_type {
			ShakeType::Induction
				if dest_sockid == SocketId(0) && shake.info == HandshakeVsInfo::V4(SocketType::Datagram) =>
			{
				let cookie = self.cookie(from, self.bucket(now), caller);
				Action::SendPacket((
					induction_response(&self.settings, self.socket_id, timestamp, shake, cookie),
					from,
				))
			}
			ShakeType::Conclusion => {
				let bucket = self.bucket(now);
				let Some(minted) = [bucket, bucket.saturating_sub(1)]
					.into_iter()
					.find(|bucket| self.cookie(from, *bucket, caller) == shake.syn_cookie)
				else {
					self.stats.rx_unsolicited += 1;
					return Action::WaitForInput;
				};
				// The caller of the current or an ended session at this address, concluding
				// again, is a copy of a handshake already answered.
				self.forget_expired(from, now);
				let retired = self.retired.get(&from).map_or(&[][..], Vec::as_slice);
				let replaced = self.sessions.get(&from);
				if replaced.is_some_and(|session| session.caller == caller)
					|| retired.iter().any(|(retired, _)| *retired == caller)
				{
					self.stats.rx_unsolicited += 1;
					return Action::WaitForInput;
				}
				// Admit it only if the callers this address is remembered for, including the
				// one it replaces and its own, fit.
				let callers = retired.len() + usize::from(replaced.is_some_and(|s| s.state.retires())) + 1;
				if callers > CALLERS_PER_ADDRESS {
					self.stats.rx_unsolicited += 1;
					return Action::WaitForInput;
				}
				let cookie = shake.syn_cookie;
				let cookie_expiry = self.start_time.saturating_add(
					COOKIE_BUCKET.saturating_mul(u32::try_from(minted.saturating_add(2)).unwrap_or(u32::MAX)),
				);

				// The conclusion repeats what the induction carried, so its response can be
				// rebuilt for a caller that retransmits its induction.
				let induction = HandshakeControlInfo {
					shake_type: ShakeType::Induction,
					info: HandshakeVsInfo::V5(HsV5Info::default()),
					..shake.clone()
				};
				let local_sockid = self.rng.random();
				let listen = Listen::concluding(
					self.settings.clone(),
					local_sockid,
					self.rng.fork(),
					from,
					cookie,
					induction_response(&self.settings, local_sockid, timestamp, induction, cookie),
				);
				let packet = Packet::Control(ControlPacket {
					timestamp,
					dest_sockid,
					control_type: ControlTypes::Handshake(shake),
				});
				let session_id = SessionId(from, self.next_generation);
				self.next_generation = self
					.next_generation
					.checked_add(1)
					.expect("session generations exhausted");
				let mut session = Session {
					local_sockid,
					caller,
					cookie,
					cookie_expiry,
					id: session_id,
					state: SessionState::ConclusionWait(listen),
					last_seen: now,
				};
				let action = session.state.handle_packet(now, session_id, (packet, from));
				if let Some(replaced) = self.sessions.insert(from, session)
					&& replaced.state.retires()
				{
					self.retire(from, replaced, now);
				}
				action
			}
			_ => {
				self.stats.rx_unsolicited += 1;
				Action::WaitForInput
			}
		}
	}

	/// Panics if the listener, just after a timer, remembers an ended caller whose cookies
	/// have expired, or one past the expiry of any cookie it could replay, or more callers at an
	/// address than [`CALLERS_PER_ADDRESS`]. Those bound this memory by the addresses that
	/// answer, however many callers each names.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self, now: Instant) {
		for (from, callers) in &self.retired {
			assert!(!callers.is_empty(), "{from} keeps an empty record");
			let live = usize::from(self.sessions.contains_key(from));
			assert!(
				callers.len() + live <= CALLERS_PER_ADDRESS,
				"{from} remembers {} callers beside {live} session",
				callers.len()
			);
			for (_, until) in callers {
				assert!(now < *until, "a retired caller outlived its cookies at {until:?}");
				assert!(
					*until <= now.saturating_add(2 * COOKIE_BUCKET),
					"a retired caller is kept until {until:?}, past {now:?}'s cookies"
				);
			}
		}
	}

	/// When the listener next needs [`Input::Timer`]: a session's peer goes idle, a retired
	/// caller's cookies expire, or statistics are due.
	pub fn next_timer(&self, now: Instant) -> Instant {
		let idle = self.settings.peer_idle_timeout;
		let sessions = self.sessions.values().map(|s| s.last_seen.saturating_add(idle));
		let retired = self.retired.values().flatten().map(|(_, until)| *until);
		sessions
			.chain(retired)
			.fold(self.stats_timer.next_instant(), Instant::min)
			.max(now)
	}

	/// The cookie bucket `now` falls in.
	fn bucket(&self, now: Instant) -> u64 {
		now.saturating_duration_since(self.start_time).as_secs() / COOKIE_BUCKET.as_secs()
	}

	/// The SYN cookie for the handshake identity `caller` at `from` in `bucket`, which only this
	/// listener can mint. A duplicate induction gets the same cookie within a bucket.
	fn cookie(&self, from: SocketAddr, bucket: u64, caller: Caller) -> i32 {
		let mut mac = Hmac::<Sha1>::new_from_slice(&*self.cookie_key).expect("HMAC takes any key length");
		let ip = match from.ip() {
			std::net::IpAddr::V4(ip) => ip.to_ipv6_mapped(),
			std::net::IpAddr::V6(ip) => ip,
		};
		mac.update(&ip.octets());
		mac.update(&from.port().to_be_bytes());
		mac.update(&bucket.to_be_bytes());
		mac.update(&caller.0.0.to_be_bytes());
		mac.update(&caller.1.as_raw().to_be_bytes());
		// The handshake's field keeps 32 bits of the MAC.
		let tag = mac.finalize().into_bytes();
		i32::from_be_bytes([tag[0], tag[1], tag[2], tag[3]])
	}

	/// Remember an ended session's caller while its cookie is still accepted. Admission left
	/// room for it.
	fn retire(&mut self, from: SocketAddr, session: Session, now: Instant) {
		if now < session.cookie_expiry {
			self.retired
				.entry(from)
				.or_default()
				.push((session.caller, session.cookie_expiry));
		}
	}

	/// Forget `from`'s retired callers whose cookies have expired.
	fn forget_expired(&mut self, from: SocketAddr, now: Instant) {
		if let Some(callers) = self.retired.get_mut(&from) {
			callers.retain(|(_, until)| now < *until);
			if callers.is_empty() {
				self.retired.remove(&from);
			}
		}
	}

	/// Remove `from`'s session. One that never opened can start over with the same conclusion,
	/// since nothing was sent under its keys.
	fn remove_session(&mut self, from: SocketAddr, now: Instant) {
		if let Some(session) = self.sessions.remove(&from)
			&& session.state.retires()
		{
			self.retire(from, session, now);
		}
	}

	fn handle_packet_receive_error(&mut self, now: Instant, error: ReceivePacketError) -> Action<'_> {
		use ReceivePacketError::*;
		match error {
			Parse(_) => {
				// At debug, since anyone can send garbage and would otherwise fill the log.
				self.debug(now, "packet", &error);
				self.stats.rx_parse_errors += 1;
			}
			Io(_) => {
				self.warn(now, "packet", &error);
				self.stats.rx_io_errors += 1;
			}
		}

		Action::WaitForInput
	}

	fn expire_session(&mut self, from: SocketAddr, now: Instant) {
		if self
			.sessions
			.get(&from)
			.is_some_and(|session| now.saturating_duration_since(session.last_seen) >= self.settings.peer_idle_timeout)
		{
			self.remove_session(from, now);
		}
	}

	fn session(&mut self, id: SessionId, now: Instant) -> Option<&mut Session> {
		self.expire_session(id.0, now);
		self.sessions.get_mut(&id.0).filter(|session| session.id == id)
	}

	fn handle_access_control_response(
		&mut self,
		now: Instant,
		session_id: SessionId,
		response: AccessControlResponse,
	) -> Action<'_> {
		match self.session(session_id, now) {
			Some(session) => {
				let mut action = session.state.handle_access_control_response(session_id, response);
				if let Action::OpenConnection(_, opened) = &mut action {
					opened.1.settings.peer_last_seen = session.last_seen;
				}
				action
			}
			None => Action::WaitForInput,
		}
	}

	fn handle_timer(&mut self, now: Instant) -> Action<'_> {
		// A peer silent this long is gone, whatever state its session is in; an open
		// connection closes itself on the same timeout.
		let timeout = self.settings.peer_idle_timeout;
		let expired: Vec<_> = self
			.sessions
			.iter()
			.filter(|(_, session)| now.saturating_duration_since(session.last_seen) >= timeout)
			.map(|(from, _)| *from)
			.collect();
		for from in expired {
			self.remove_session(from, now);
		}
		self.retired.retain(|_, callers| {
			callers.retain(|(_, until)| now < *until);
			!callers.is_empty()
		});

		if self.stats_timer.check_expired(now).is_some() {
			Action::UpdateStatistics(&self.stats)
		} else {
			Action::WaitForInput
		}
	}

	fn handle_success(&mut self, now: Instant, result_of: ResultOf) -> Action<'_> {
		use ResultOf::*;
		match result_of {
			SendPacket(_) => {
				self.stats.tx_packets += 1;
			}
			RequestAccess(_) => {
				self.stats.cx_inbound += 1;
			}
			// The session stays, answering a retried conclusion with the same refusal, until
			// its caller goes silent.
			RejectConnection(_) => {
				self.stats.cx_rejected += 1;
			}
			OpenConnection(id) => {
				if let Some(session) = self.session(id, now)
					&& matches!(session.state, SessionState::Opening)
				{
					session.state = SessionState::Open;
					self.stats.cx_opened += 1;
				}
			}
			DelegatePacket(_) => {
				self.stats.delegated_packets += 1;
			}
			DropConnection(session_id) => {
				self.stats.cx_dropped += 1;
				if self.session(session_id, now).is_some() {
					self.remove_session(session_id.0, now);
				}
			}
			UpdateStatistics => {}
		}
		Action::WaitForInput
	}

	fn handle_failure(&mut self, now: Instant, result_of: ResultOf) -> Action<'_> {
		self.warn(now, "failure", &result_of);

		use ResultOf::*;
		match result_of {
			RequestAccess(id) => {
				if self.session(id, now).is_some_and(|s| s.state.is_pending()) {
					self.remove_session(id.0, now);
				}
				Action::WaitForInput
			}
			OpenConnection(id) => {
				if let Some(session) = self.session(id, now)
					&& matches!(session.state, SessionState::Opening)
				{
					session.state = SessionState::Dropping;
					return Action::DropConnection(id);
				}
				Action::WaitForInput
			}
			DelegatePacket(id) if self.session(id, now).is_some() => Action::DropConnection(id),
			_ => Action::WaitForInput,
		}
	}

	fn debug(&self, now: Instant, tag: &str, detail: &impl Debug) {
		tracing::debug!(
			elapsed = ?TimeSpan::from_interval(self.start_time, now),
			local = %self.local_address,
			reason = tag,
			"{detail:?}"
		);
	}

	fn warn(&self, now: Instant, tag: &str, detail: &impl Debug) {
		tracing::warn!(
			elapsed = ?TimeSpan::from_interval(self.start_time, now),
			local = %self.local_address,
			reason = tag,
			"{detail:?}"
		);
	}
}

#[cfg(test)]
mod test {
	use assert_matches::assert_matches;
	use std::{
		net::{IpAddr, Ipv4Addr},
		time::Duration,
	};

	use crate::options::{KeySize, PacketCount, PacketSize, SrtVersion};

	use super::*;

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
		assert!(listener.sessions.is_empty(), "an induction keeps no state");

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
		assert_matches!(action, Action::RejectConnection(_, Some((Packet::Control(_), _))));

		let action = packet(&mut listener, start(), build_hs_pack(test_conclusion(cookie)));
		assert_matches!(action, Action::RejectConnection(_, Some((Packet::Control(_), _))));

		let action = listener.handle_input(start(), Input::Success(ResultOf::RejectConnection(session_id())));
		assert_eq!(action, Action::WaitForInput);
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
		assert!(listener.sessions.is_empty());

		// Two buckets on, the cookie is stale.
		let stale = start().saturating_add(2 * COOKIE_BUCKET);
		let action = packet(&mut listener, stale, build_hs_pack(test_conclusion(cookie)));
		assert_eq!(action, Action::WaitForInput);
		assert!(listener.sessions.is_empty());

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
		assert!(listener.sessions.is_empty());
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
		// A late copy of the first caller's conclusion can't displace its replacement.
		assert_eq!(packet(&mut listener, now, first.clone()), Action::WaitForInput);
		open(&mut listener, now, new);

		// A replacement's replacement waits until the first caller's cookies expire, so the
		// address never holds more than its session and one retired caller.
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
		listener.assert_bounded(now);
		let later = now.saturating_add(2 * COOKIE_BUCKET);
		let admitted = third(&mut listener, later);
		assert_matches!(packet(&mut listener, later, admitted), Action::RequestAccess(..));
		assert_eq!(packet(&mut listener, later, first), Action::WaitForInput);
		listener.assert_bounded(later);
	}

	/// Callers that conclude and are refused, each under a new identity from one address, cost
	/// that address no more memory than [`CALLERS_PER_ADDRESS`], however many there are.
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
		assert_eq!(listener.retired.values().flatten().count(), 1);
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
		assert!(listener.sessions.is_empty());
		assert_eq!(packet(&mut listener, expiry, conclusion), Action::WaitForInput);
		let past = now.saturating_add(COOKIE_BUCKET.saturating_mul(2));
		listener.handle_input(past, Input::Timer);
		assert!(
			listener.retired.is_empty(),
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
		assert_eq!(listener.sessions.len(), 1);

		let timeout = listener.settings.peer_idle_timeout;
		listener.handle_input(start().saturating_add(timeout / 2), Input::Timer);
		assert_eq!(listener.sessions.len(), 1, "still within the timeout");

		listener.handle_input(start().saturating_add(timeout), Input::Timer);
		assert!(listener.sessions.is_empty());
	}
}
