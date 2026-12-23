pub(crate) mod accept;
mod input;
mod session;
mod statistics;

use std::{
	collections::{BTreeSet, HashMap, VecDeque},
	fmt::Debug,
	net::SocketAddr,
	time::Duration,
};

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

/// The callers one address can hold memory for, each a live session or the retired caller of
/// one that ended: a caller and the restart that follows it. A conclusion that would need more
/// waits for a session to end and its caller's cookies to expire, at most two cookie buckets.
const CALLERS_PER_ADDRESS: usize = 2;

/// The refused callers a listener remembers: as many as one IPv4 address can hold at once, at
/// every port it can send from.
const REFUSALS: usize = u16::MAX as usize * CALLERS_PER_ADDRESS;

/// Accepts many SRT callers on one socket, demultiplexing them by remote address and caller.
///
/// Inductions are answered statelessly with a keyed SYN cookie, so a session exists only for
/// a caller that proved it receives at its address by echoing the cookie in its conclusion.
/// Every session is dropped once its peer has been silent for the peer idle timeout, so the
/// session table is bounded by the callers that answer, not by the packets anyone sends.
/// A caller the driver accepts is remembered until its cookie expires, and one waiting for an
/// answer until it gets one or the peer idle timeout passes, after which it is asked about again,
/// so the driver bounds both by whom it refuses. Only the most recent refused callers are
/// remembered, about 130,000: an older one that concludes again is asked about again.
///
/// Each caller at an address gets its own session, as in libsrt: a conclusion reaches the
/// session its caller's socket id and initial sequence number opened, and every other packet
/// the session whose socket id it is addressed to. A caller restarting from the same address
/// gets a session beside the earlier one, so the driver may hold two connections for an
/// address, and the earlier one closes on its own idle timeout once its caller is gone. A late
/// conclusion from a caller that restarted before the listener answered it opens a session
/// of its own the same way, leaving the newer caller's session alone. An address holds at most
/// two callers, live or retired, so a conclusion that would need more is ignored until a
/// session ends and its caller's cookies expire.
#[derive(Debug)]
pub struct MultiplexListener {
	start_time: Instant,
	/// For the log, if the driver says.
	local_address: Option<SocketAddr>,
	settings: ConnInitSettings,
	/// The socket id induction responses carry.
	socket_id: SocketId,
	/// Draws each session's socket id and keys.
	rng: Rng,
	/// The HMAC key SYN cookies are minted with, random per listener.
	cookie_key: Zeroizing<[u8; 20]>,
	/// The callers at each address holding any.
	callers: HashMap<SocketAddr, Address>,
	/// Each address in `callers` once, at its [`Address::wake`].
	deadlines: BTreeSet<(Instant, SocketAddr)>,
	/// The last sessions refused, oldest first, whether or not `callers` still remembers them:
	/// it remembers no refused caller but these.
	refused: VecDeque<SessionId>,
	/// The most `refused` holds: [`REFUSALS`], but in tests.
	max_refused: usize,
	next_generation: u64,
	stats: ListenerStatistics,
	stats_timer: Timer,
}

/// The callers at one address, and when the listener next checks them.
#[derive(Debug)]
struct Address {
	/// At most [`CALLERS_PER_ADDRESS`], none of them twice.
	slots: Vec<Slot>,
	/// When its entry in [`MultiplexListener::deadlines`] comes due: no later than any slot's
	/// deadline. A live session's deadline moves with every packet, so the entry stays put until
	/// it comes due, and only then moves to the earliest deadline left.
	wake: Instant,
}

impl Address {
	/// Bring `from`'s entry in `deadlines` in line with its slots at `now`, removing it with the
	/// last one.
	fn arm(&mut self, from: SocketAddr, now: Instant, idle: Duration, deadlines: &mut BTreeSet<(Instant, SocketAddr)>) {
		let next = self.slots.iter().map(|slot| slot.deadline(idle)).min();
		if next.is_some_and(|next| self.wake <= next && now < self.wake) {
			return;
		}
		deadlines.remove(&(self.wake, from));
		if let Some(next) = next {
			deadlines.insert((next, from));
			self.wake = next;
		}
	}
}

/// A caller's handshake identity: its socket id and initial sequence number.
type Caller = (SocketId, SeqNumber);

/// What the listener remembers of one caller at an address.
#[derive(Debug)]
enum Slot {
	/// Its session, until its peer goes silent, its connection drops, or newer refusals push a
	/// refused one out. Boxed, since most of the callers in a flood are retired ones.
	Live(Box<Session>),
	/// An ended session's caller the listener answered, until its cookie expires, so a late
	/// copy of its conclusion can't open the session again.
	Retired {
		/// The generation of its session's [`SessionId`].
		generation: u64,
		caller: Caller,
		until: Instant,
	},
}

impl Slot {
	fn caller(&self) -> Caller {
		match self {
			Self::Live(session) => session.caller,
			Self::Retired { caller, .. } => *caller,
		}
	}

	fn generation(&self) -> u64 {
		match self {
			Self::Live(session) => session.id.1,
			Self::Retired { generation, .. } => *generation,
		}
	}

	/// End its session, returning whether the caller is still remembered: only while its cookie
	/// is accepted, and only if the listener answered it. One that never opened can start over
	/// with the same conclusion, since nothing was sent under its keys.
	fn end(&mut self, now: Instant) -> bool {
		if let Self::Live(session) = self {
			if !session.state.retires() {
				return false;
			}
			*self = Self::Retired {
				generation: session.id.1,
				caller: session.caller,
				until: session.cookie_expiry,
			};
		}
		matches!(self, Self::Retired { until, .. } if now < *until)
	}

	/// When a session's peer has been silent for `idle`, or has waited that long for an answer however
	/// often it asks, or a retired caller's cookies expire.
	fn deadline(&self, idle: Duration) -> Instant {
		#[cfg(test)]
		test::VISITS.set(test::VISITS.get() + 1);
		match self {
			Self::Live(session) => {
				let since = session.state.waiting_since().unwrap_or(session.last_seen);
				since.saturating_add(idle)
			}
			Self::Retired { until, .. } => *until,
		}
	}
}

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
		Self::with_address(now, Some(local_address), settings, rng)
	}

	fn with_address(
		now: Instant,
		local_address: Option<SocketAddr>,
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
			callers: Default::default(),
			deadlines: Default::default(),
			refused: Default::default(),
			max_refused: REFUSALS,
			next_generation: 0,
			stats: Default::default(),
			stats_timer: Timer::new(now, Duration::from_secs(1)),
		}
	}

	/// Consume one event without waiting. For each action except [`Action::WaitForInput`] and
	/// [`Action::Close`], save [`NextInputContext::for_action`] and feed the result back via
	/// [`NextInputContext::input_from`]. Process the returned action in turn.
	///
	/// On [`Action::WaitForInput`], wait for a datagram, an access decision or [`Self::next_timer`],
	/// whichever comes first. Drive each installed connection and its timers independently.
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

	fn handle_packet(&mut self, now: Instant, packet: (Packet, SocketAddr)) -> Action<'static> {
		self.stats.rx_packets += 1;
		let from = packet.1;
		self.expire(from, now);
		if let Some(session) = self.route(from, &packet.0) {
			// Never back, whatever the driver's clock does, so a deadline only moves later.
			session.last_seen = session.last_seen.max(now);
			return session.state.handle_packet(session.id, packet);
		}

		// Outside a session, only a handshake means anything: an induction is answered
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
				// A caller this address already holds, concluding again under another cookie or
				// once its session ended, is a copy of a handshake already answered. Admit a new
				// one only if it fits beside them. Forgetting a retired caller early instead would
				// let a late copy of its conclusion open its session again under the same keys, so
				// a caller restarting again from the same port waits for the oldest cookie to expire.
				let slots = self.callers.get(&from).map_or(&[][..], |address| &address.slots);
				if slots.iter().any(|slot| slot.caller() == caller) || slots.len() >= CALLERS_PER_ADDRESS {
					self.stats.rx_unsolicited += 1;
					return Action::WaitForInput;
				}
				let cookie = shake.syn_cookie;
				let cookie_expiry = self.start_time.saturating_add(
					COOKIE_BUCKET.saturating_mul(u32::try_from(minted.saturating_add(2)).unwrap_or(u32::MAX)),
				);

				let local_sockid = self.rng.random();
				let listen = Listen::concluding(self.settings.clone(), local_sockid, self.rng.fork(), from, cookie);
				let packet = Packet::Control(ControlPacket {
					timestamp,
					dest_sockid,
					control_type: ControlTypes::Handshake(shake),
				});
				let session_id = SessionId(from, self.next_generation);
				let Some((state, action)) = SessionState::conclude(listen, now, session_id, (packet, from)) else {
					self.stats.rx_unsolicited += 1;
					return Action::WaitForInput;
				};
				self.next_generation = self
					.next_generation
					.checked_add(1)
					.expect("session generations exhausted");
				let idle = self.settings.peer_idle_timeout;
				let slot = Slot::Live(Box::new(Session {
					local_sockid,
					caller,
					cookie,
					cookie_expiry,
					id: session_id,
					state,
					last_seen: now,
				}));
				let address = self.callers.entry(from).or_insert_with(|| {
					let wake = slot.deadline(idle);
					self.deadlines.insert((wake, from));
					Address {
						slots: Vec::with_capacity(CALLERS_PER_ADDRESS),
						wake,
					}
				});
				address.slots.push(slot);
				address.arm(from, now, idle, &mut self.deadlines);
				if matches!(action, Action::RejectConnection(..)) {
					self.remember_refusal(session_id, now);
				}
				action
			}
			_ => {
				self.stats.rx_unsolicited += 1;
				Action::WaitForInput
			}
		}
	}

	/// Panics if the listener, just after a timer, keeps a session whose peer has been silent for
	/// its idle timeout, or remembers an ended caller whose cookies have expired, or one past the
	/// expiry of any cookie it could replay, or a caller twice, or more callers at an address
	/// than [`CALLERS_PER_ADDRESS`], or a refused caller that isn't one of the last
	/// `max_refused`. Those bound this memory by the callers the driver accepts or leaves
	/// waiting, however many conclude.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self, now: Instant) {
		self.assert_armed();
		assert!(self.refused.len() <= self.max_refused, "remembers too many refusals");
		let refused: std::collections::HashSet<_> = self.refused.iter().collect();
		for (from, Address { slots, .. }) in &self.callers {
			assert!(
				(1..=CALLERS_PER_ADDRESS).contains(&slots.len()),
				"{from} remembers {} callers",
				slots.len()
			);
			for (i, slot) in slots.iter().enumerate() {
				assert!(
					slots[..i].iter().all(|earlier| earlier.caller() != slot.caller()),
					"{from} remembers {:?} twice",
					slot.caller()
				);
				let until = match slot {
					Slot::Live(session) => {
						assert!(
							!matches!(session.state, SessionState::Rejecting(..)) || refused.contains(&session.id),
							"{from}'s refusal is never forgotten"
						);
						assert!(
							session.last_seen <= now && now < slot.deadline(self.settings.peer_idle_timeout),
							"{from}'s session outlived its idle timeout, last seen at {:?}",
							session.last_seen
						);
						session.cookie_expiry
					}
					Slot::Retired { until, .. } => {
						assert!(now < *until, "a retired caller outlived its cookies at {until:?}");
						*until
					}
				};
				assert!(
					until <= now.saturating_add(2 * COOKIE_BUCKET),
					"{from}'s caller is kept until {until:?}, past {now:?}'s cookies"
				);
			}
		}
	}

	/// Panics unless every remembered address has exactly one deadline, no later than any of its
	/// callers', and no other address has one.
	#[cfg(any(test, feature = "fuzz"))]
	fn assert_armed(&self) {
		assert_eq!(
			self.deadlines.len(),
			self.callers.len(),
			"a deadline for each address held"
		);
		for (from, address) in &self.callers {
			assert!(
				self.deadlines.contains(&(address.wake, *from)),
				"{from} has no deadline at {:?}",
				address.wake
			);
			for slot in &address.slots {
				let deadline = slot.deadline(self.settings.peer_idle_timeout);
				assert!(
					address.wake <= deadline,
					"{from} is checked at {:?}, after {deadline:?}",
					address.wake
				);
			}
		}
	}

	/// When the listener next needs [`Input::Timer`]: a session's peer may have gone idle, a
	/// retired caller's cookies expire, or statistics are due. A session heard from since its
	/// deadline was set wakes the driver once at the old one, which moves it.
	pub fn next_timer(&self, now: Instant) -> Instant {
		let stats = self.stats_timer.next_instant();
		self.next_deadline().map_or(stats, |wake| stats.min(wake)).max(now)
	}

	/// When the listener next checks on a caller it remembers.
	fn next_deadline(&self) -> Option<Instant> {
		self.deadlines.first().map(|(wake, _)| *wake)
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

	/// The session at `from` that `packet` belongs to: a conclusion's, the one its caller opened
	/// with that cookie, and any other packet's but an induction's, the one it is addressed to.
	fn route(&mut self, from: SocketAddr, packet: &Packet) -> Option<&mut Session> {
		let handshake = packet.control().and_then(|control| match &control.control_type {
			ControlTypes::Handshake(hs) => Some(hs),
			_ => None,
		});
		if handshake.is_some_and(|hs| hs.shake_type == ShakeType::Induction) {
			return None;
		}
		let conclusion = handshake.filter(|hs| hs.shake_type == ShakeType::Conclusion);
		let belongs = |session: &Session| match conclusion {
			Some(hs) => (hs.socket_id, hs.init_seq_num) == session.caller && hs.syn_cookie == session.cookie,
			None => packet.dest_sockid() == session.local_sockid,
		};
		self.callers
			.get_mut(&from)?
			.slots
			.iter_mut()
			.find_map(|slot| match slot {
				Slot::Live(session) if belongs(session) => Some(&mut **session),
				_ => None,
			})
	}

	/// End `from`'s sessions whose peers have been silent for the idle timeout, and forget its
	/// retired callers whose cookies have expired.
	fn expire(&mut self, from: SocketAddr, now: Instant) {
		let idle = self.settings.peer_idle_timeout;
		self.retain(from, now, |slot| now < slot.deadline(idle) || slot.end(now));
	}

	/// End `from`'s session `id`.
	fn remove_session(&mut self, id: SessionId, now: Instant) {
		self.retain(id.0, now, |slot| slot.generation() != id.1 || slot.end(now));
	}

	/// Remember that `id`'s caller was refused, forgetting the oldest refusal past the limit. That
	/// turns nobody away: nothing was sent under a refused caller's keys, so one that concludes
	/// again is only asked about again.
	fn remember_refusal(&mut self, id: SessionId, now: Instant) {
		self.refused.push_back(id);
		if self.refused.len() > self.max_refused
			&& let Some(oldest) = self.refused.pop_front()
		{
			self.retain(oldest.0, now, |slot| slot.generation() != oldest.1);
		}
	}

	/// Keep each of `from`'s callers that `keep` does.
	fn retain(&mut self, from: SocketAddr, now: Instant, keep: impl FnMut(&mut Slot) -> bool) {
		let Some(address) = self.callers.get_mut(&from) else {
			return;
		};
		address.slots.retain_mut(keep);
		address.arm(from, now, self.settings.peer_idle_timeout, &mut self.deadlines);
		if address.slots.is_empty() {
			self.callers.remove(&from);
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

	fn session(&mut self, id: SessionId, now: Instant) -> Option<&mut Session> {
		self.expire(id.0, now);
		self.callers
			.get_mut(&id.0)?
			.slots
			.iter_mut()
			.find_map(|slot| match slot {
				Slot::Live(session) if session.id == id => Some(&mut **session),
				_ => None,
			})
	}

	fn handle_access_control_response(
		&mut self,
		now: Instant,
		session_id: SessionId,
		response: AccessControlResponse,
	) -> Action<'static> {
		match self.session(session_id, now) {
			Some(session) => {
				let asked = session.state.is_pending();
				let mut action = session.state.handle_access_control_response(now, session_id, response);
				match &mut action {
					Action::OpenConnection(_, opened) => opened.1.settings.peer_last_seen = session.last_seen,
					Action::RejectConnection(..) if asked => self.remember_refusal(session_id, now),
					_ => {}
				}
				action
			}
			None => Action::WaitForInput,
		}
	}

	/// End every session whose peer is gone: one silent this long is, whatever state its session is
	/// in. An open connection closes itself on the same timeout.
	fn expire_due(&mut self, now: Instant) {
		while self.next_deadline().is_some_and(|wake| wake <= now)
			&& let Some((_, from)) = self.deadlines.pop_first()
		{
			// Arms the address again, past `now`, if it still holds a caller.
			self.expire(from, now);
		}
	}

	fn handle_timer(&mut self, now: Instant) -> Action<'_> {
		self.expire_due(now);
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
			// its caller goes silent or newer refusals push it out.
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
				self.remove_session(session_id, now);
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
					self.remove_session(id, now);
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
			local = self.local_address.map(tracing::field::display),
			reason = tag,
			"{detail:?}"
		);
	}

	fn warn(&self, now: Instant, tag: &str, detail: &impl Debug) {
		tracing::warn!(
			elapsed = ?TimeSpan::from_interval(self.start_time, now),
			local = self.local_address.map(tracing::field::display),
			reason = tag,
			"{detail:?}"
		);
	}
}

#[cfg(test)]
mod model;
#[cfg(test)]
mod test;
