//! Replays every bounded history of a real [`Listener`] and the [`Connect`] callers dialing it from
//! one address: inductions, conclusions delivered late, again, or never, a caller restarting with a
//! new identity, SYN-cookie bucket ticks, the driver's verdicts in any order, and the connections it
//! removes.

use std::panic::{AssertUnwindSafe, catch_unwind};

use klaw::{Disabled, History, ReplayCx};

use super::*;
use crate::protocol::pending_connection::connect::{
	ConclusionStep, ConclusionWait, Connect, InductionStep, InductionWait,
};
use crate::tests::peer::{parse, seed_from_u64, transmit};

const LISTENER: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 2000);
const CALLER: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 8765);
/// Half a cookie bucket, so two ticks rotate the bucket and every tick outlasts the idle timeout.
const TICK: Duration = Duration::from_secs(30);
/// The callers that dial from [`CALLER`], each a restart of the one before.
const CALLERS: usize = 2;
/// The access requests the driver may answer: each caller's, and one readmitted after a drop.
const REQUESTS: usize = 3;
/// The longest witness takes six events.
const DEPTH: usize = 7;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
	Accept,
	Reject,
	/// The driver drops the request, which leaves the caller waiting until it expires.
	Drop,
	/// The driver has no room for the caller, which can ask again.
	Ignore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	/// Caller `c`'s induction reaches the listener, and the answer reaches the live caller. The
	/// first induction of a later caller restarts the process at the same address; later ones
	/// are copies arriving again, whatever phase the caller is in or whether it restarted.
	Induce(usize),
	/// The `k`th conclusion sent reaches the listener, however long ago it was sent and however
	/// often it arrived before, and the answer reaches the live caller.
	Conclude(usize),
	/// The driver answers the `k`th access request.
	Verdict(usize, Verdict),
	/// The driver's connection to caller `c` is over.
	Remove(usize),
	/// Half a cookie bucket passes and the listener's timer fires.
	Tick,
}

/// Where a caller's handshake stands.
enum Dial {
	Induction(Connect<InductionWait>),
	Conclusion(Connect<ConclusionWait>),
	Open,
	Rejected,
	Failed,
}

/// One caller process and its handshake identity.
struct Caller {
	identity: super::Caller,
	/// The induction it sent, which may arrive again at any time.
	induction: Packet,
	dial: Dial,
}

/// One access request.
struct Request {
	id: ConnectionId,
	/// The caller it asks about.
	caller: usize,
	answered: bool,
	/// The tick it was asked in, which its caller's session does not outlive.
	ticks: u32,
}

/// The connection the driver holds to a caller.
#[derive(Clone, Copy)]
struct Opened {
	id: ConnectionId,
	socket: SocketId,
	/// The tick its caller was last heard in.
	ticks: u32,
	removed: bool,
}

/// A replayed history: the listener, its callers, and what the driver saw.
struct Run {
	listener: Listener,
	/// The callers waiting for a verdict.
	unanswered: HashMap<ConnectionId, Incoming>,
	now: Instant,
	callers: Vec<Caller>,
	/// Each conclusion a caller sent, which caller sent it, and when its cookie was minted.
	conclusions: Vec<(usize, Packet, Instant)>,
	requests: Vec<Request>,
	/// Whether each caller waits for a verdict.
	waiting: [bool; CALLERS],
	ticks: u32,
	/// Which callers the driver accepted.
	accepted: [bool; CALLERS],
	/// Which callers the driver rejected.
	denied: [bool; CALLERS],
	/// The connection the listener opened to each caller.
	opened: [Option<Opened>; CALLERS],
	/// Which callers the listener refused.
	refused: [bool; CALLERS],
	/// For each caller the listener answered, a packet it may still send, which must reach the
	/// caller's session: a refused caller's conclusion, or a keepalive to an opened one's socket.
	probes: Vec<(usize, Packet)>,
	/// Whether the listener admitted a conclusion whose cookie was minted in the bucket before.
	previous_bucket_admitted: bool,
	/// Whether the listener ignored a conclusion whose cookie had expired.
	expired_cookie_ignored: bool,
	/// Whether the listener admitted a conclusion from a caller after answering a later one.
	late_admitted: bool,
}

fn identity(caller: &api::Caller) -> super::Caller {
	(SocketId(caller.socket), SeqNumber::new_truncate(caller.sequence))
}

impl Run {
	fn new() -> Self {
		Self {
			listener: Listener::new(Instant::ZERO, &Config::default(), seed_from_u64(1)),
			unanswered: HashMap::new(),
			now: Instant::ZERO,
			callers: Vec::new(),
			conclusions: Vec::new(),
			requests: Vec::new(),
			waiting: [false; CALLERS],
			ticks: 0,
			accepted: [false; CALLERS],
			denied: [false; CALLERS],
			previous_bucket_admitted: false,
			expired_cookie_ignored: false,
			opened: [None; CALLERS],
			refused: [false; CALLERS],
			probes: Vec::new(),
			late_admitted: false,
		}
	}

	fn require(cx: &mut ReplayCx, holds: bool, rule: &'static str) {
		cx.require(holds, rule);
	}

	/// Whether the listener answered this caller, after which it never asks about it again.
	fn answered(&self, caller: usize) -> bool {
		self.opened[caller].is_some() || self.refused[caller]
	}

	/// The caller with this identity.
	fn caller(&self, identity: super::Caller) -> usize {
		self.callers
			.iter()
			.position(|caller| caller.identity == identity)
			.expect("only the model's callers conclude")
	}

	/// The listener's sessions at [`CALLER`].
	fn sessions(&self) -> impl Iterator<Item = api::Caller> {
		self.listener
			.callers
			.get(&CALLER)
			.into_iter()
			.flat_map(|address| address.all())
			.filter(|caller| caller.stage != api::Stage::Retired)
	}

	/// The session `packet` reaches. It arrives at the origin, so the session is heard no later for it.
	fn route(&mut self, packet: &Packet) -> Option<ConnectionId> {
		let (generation, _) = self.listener.hear(CALLER, packet, Instant::ZERO)?;
		Some(ConnectionId {
			remote: CALLER,
			generation,
		})
	}

	/// The session each answered caller other than `sender` reaches, by the probe that does.
	fn held(&mut self, sender: usize) -> Vec<(ConnectionId, Packet)> {
		let probes: Vec<_> = self.probes.iter().filter(|(c, _)| *c != sender).cloned().collect();
		probes
			.into_iter()
			.filter_map(|(_, probe)| Some((self.route(&probe)?, probe)))
			.collect()
	}

	fn step(&mut self, event: Event, cx: &mut ReplayCx) -> Result<(), Disabled> {
		match event {
			Event::Induce(c) if c == self.callers.len() => {
				let connect = Connect::new(
					LISTENER,
					CALLER.ip(),
					ConnInitSettings::default(),
					None,
					seed_from_u64(10 + c as u64),
				);
				let identity = (connect.local_sockid, connect.starting_send_seqnum);
				let (connect, induction) = connect.start();
				self.callers.push(Caller {
					identity,
					induction: induction.clone(),
					dial: Dial::Induction(connect),
				});
				self.deliver(induction, cx);
			}
			Event::Induce(c) if c < self.callers.len() => self.deliver(self.callers[c].induction.clone(), cx),
			Event::Conclude(k) if k < self.conclusions.len() => {
				let (sender, conclusion, minted) = self.conclusions[k].clone();
				let held = self.held(sender);
				let late = (sender + 1..self.callers.len()).any(|newer| self.answered(newer));
				let requests = self.requests.len();
				// With nothing remembered at the address, only the cookie can refuse it.
				let unknown = !self.listener.callers.contains_key(&CALLER);
				self.deliver(conclusion, cx);
				let admitted = self.requests.len() > requests;
				let now = self.now;
				let age = self.listener.bucket(now) - self.listener.bucket(minted);
				self.previous_bucket_admitted |= admitted && age == 1;
				self.expired_cookie_ignored |= unknown && !admitted && age >= 2;
				self.late_admitted |= late && admitted;
				// Each caller has its own session, so a conclusion, however late and from whichever
				// caller, leaves every other caller the listener answered reaching its own.
				for (id, probe) in held {
					if self.route(&probe) != Some(id) {
						Self::require(cx, false, "ConclusionDisplacesAnsweredCaller");
					}
				}
			}
			Event::Verdict(k, verdict) if self.requests.get(k).is_some_and(|request| !request.answered) => {
				let request = &mut self.requests[k];
				request.answered = true;
				let (id, caller, lives) = (request.id, request.caller, request.ticks == self.ticks);
				if lives {
					self.waiting[caller] = verdict == Verdict::Drop;
				}
				match verdict {
					Verdict::Accept => self.accepted[caller] = true,
					Verdict::Reject => self.denied[caller] = true,
					Verdict::Drop | Verdict::Ignore => {}
				}
				self.answer_request(id, verdict, lives, cx);
			}
			Event::Remove(c)
				if self
					.opened
					.get(c)
					.is_some_and(|open| open.is_some_and(|open| !open.removed)) =>
			{
				let open = self.opened[c].as_mut().ok_or(Disabled)?;
				open.removed = true;
				let id = open.id;
				self.listener.remove(id);
			}
			Event::Tick => {
				self.now = self.now.saturating_add(TICK);
				self.ticks += 1;
				self.waiting = [false; CALLERS];
				let now = self.now;
				self.listener.handle_timeout(now);
				assert!(self.listener.poll_timeout().is_none_or(|at| at > now), "it spins");
				if catch_unwind(AssertUnwindSafe(|| self.listener.assert_bounded())).is_err() {
					Self::require(cx, false, "Bounded");
				}
			}
			_ => return Err(Disabled),
		}
		Ok(())
	}

	/// Hand the listener a datagram from [`CALLER`], and its caller the answer.
	fn deliver(&mut self, packet: Packet, cx: &mut ReplayCx) {
		let mut bytes = Vec::new();
		packet.serialize(&mut bytes);
		let received = Received::new(CALLER, None, &bytes[..]);
		if let Some(ListenerEvent::Incoming(incoming)) = self.listener.handle(self.now, received) {
			assert_eq!(incoming.remote(), CALLER);
			let id = incoming.id;
			self.unanswered.insert(id, incoming);
			let session = self
				.sessions()
				.find(|caller| caller.generation == id.generation)
				.expect("it waits");
			self.asked(id, self.caller(identity(&session)), cx);
		}
		self.send();
	}

	/// Pass the driver's `verdict` on, for a caller that `lives` or went silent since.
	fn answer_request(&mut self, id: ConnectionId, verdict: Verdict, lives: bool, cx: &mut ReplayCx) {
		let incoming = self.unanswered.remove(&id).expect("a token for each request");
		match verdict {
			Verdict::Accept => match self.listener.accept(self.now, incoming, None) {
				Ok((_, mut connection)) if lives => match transmit(&mut connection, self.now) {
					Some(response) => self.opened(id, parse(&response), cx),
					None => Self::require(cx, false, "ResponseComesFirst"),
				},
				Err(AcceptError::Expired) if !lives => {}
				_ => Self::require(cx, false, "AcceptsAWaitingCaller"),
			},
			Verdict::Reject => self.listener.reject(incoming, RejectReason::User(4000)),
			Verdict::Ignore => self.listener.ignore(incoming),
			Verdict::Drop => drop(incoming),
		}
		self.send();
	}

	/// Send everything the listener has to.
	fn send(&mut self) {
		let mut bytes = Vec::new();
		while let Some(transmit) = self.listener.poll_transmit(&mut bytes) {
			assert_eq!(transmit.remote, CALLER);
			let packet = parse(&bytes);
			match handshake(&packet).shake_type {
				ShakeType::Rejection(_) => self.refused(packet),
				_ => self.answer(packet),
			}
		}
	}

	/// The listener asked the driver about `caller`.
	fn asked(&mut self, id: ConnectionId, caller: usize, cx: &mut ReplayCx) {
		if self.answered(caller) {
			Self::require(cx, false, "AnsweredCallerAskedAgain");
		}
		if std::mem::replace(&mut self.waiting[caller], true) {
			Self::require(cx, false, "WaitingCallerAskedAgain");
		}
		self.requests.push(Request {
			id,
			caller,
			answered: false,
			ticks: self.ticks,
		});
	}

	/// The listener refused a caller with `packet`.
	fn refused(&mut self, packet: Packet) {
		let caller = self.addressee(&packet);
		if !self.refused[caller] {
			self.refused[caller] = true;
			let (_, conclusion, _) = self
				.conclusions
				.iter()
				.find(|(sender, ..)| *sender == caller)
				.expect("a refused caller concluded");
			self.probes.push((caller, conclusion.clone()));
		}
		self.answer(packet);
	}

	/// The listener opened a connection whose first datagram is `response`.
	fn opened(&mut self, id: ConnectionId, response: Packet, cx: &mut ReplayCx) {
		let caller = self.addressee(&response);
		let shake = handshake(&response);
		if shake.shake_type != ShakeType::Conclusion {
			Self::require(cx, false, "ResponseComesFirst");
		}
		let socket = shake.socket_id;
		self.opened[caller] = Some(Opened {
			id,
			socket,
			ticks: self.ticks,
			removed: false,
		});
		self.probes.push((caller, keepalive(socket)));
		self.answer(response);
	}

	/// The caller the listener sent `packet` to.
	fn addressee(&self, packet: &Packet) -> usize {
		self.callers
			.iter()
			.position(|caller| caller.identity.0 == packet.dest_sockid())
			.expect("only the model's callers conclude")
	}

	/// Whether the driver's connections still hear their callers: each until it is removed or its
	/// caller goes silent, and nothing after.
	fn hears(&mut self) -> bool {
		let (now, ticks, listener) = (self.now, self.ticks, &mut self.listener);
		self.opened.into_iter().flatten().all(|open| {
			let mut bytes = Vec::new();
			keepalive(open.socket).serialize(&mut bytes);
			let unsolicited = listener.stats().rx_unsolicited;
			let heard = listener.handle(now, Received::new(CALLER, None, &bytes[..]));
			let dropped = listener.stats().rx_unsolicited - unsolicited;
			if open.removed || open.ticks < ticks {
				heard.is_none() && dropped == 1
			} else {
				matches!(heard, Some(ListenerEvent::Connection(id, _)) if id == open.id) && dropped == 0
			}
		})
	}

	/// Hand the live caller the listener's datagram.
	fn answer(&mut self, packet: Packet) {
		let c = self.callers.len() - 1;
		let now = self.now;
		let caller = &mut self.callers[c];
		caller.dial = match std::mem::replace(&mut caller.dial, Dial::Failed) {
			Dial::Induction(connect) => match connect.handle_packet(packet, LISTENER, now) {
				InductionStep::Concluding(connect, conclusion) => {
					self.conclusions.push((c, conclusion, now));
					Dial::Conclusion(connect)
				}
				InductionStep::Pending(connect) | InductionStep::NotHandled(connect, _) => Dial::Induction(connect),
			},
			Dial::Conclusion(connect) => match connect.handle_packet(packet, LISTENER, now) {
				Ok(ConclusionStep::Connected(_)) => Dial::Open,
				Ok(ConclusionStep::Refused(_)) => Dial::Rejected,
				Ok(ConclusionStep::Pending(connect) | ConclusionStep::NotHandled(connect, _)) => {
					Dial::Conclusion(connect)
				}
				Err(_) => Dial::Failed,
			},
			done => done,
		};
	}
}

fn handshake(packet: &Packet) -> &HandshakeControlInfo {
	match packet.control().map(|control| &control.control_type) {
		Some(ControlTypes::Handshake(shake)) => shake,
		packet => panic!("expected a handshake, got {packet:?}"),
	}
}

fn keepalive(dest_sockid: SocketId) -> Packet {
	Packet::from(ControlPacket {
		timestamp: TimeStamp::MIN,
		dest_sockid,
		control_type: ControlTypes::KeepAlive,
	})
}

struct Handshakes;

impl History for Handshakes {
	type Event = Event;
	type Observation = Run;

	fn events(&self, _: &[Event], _: &Self::Observation, out: &mut Vec<Event>) {
		out.extend((0..CALLERS).map(Event::Induce));
		out.extend((0..CALLERS).map(Event::Conclude));
		for k in 0..REQUESTS {
			out.extend(
				[Verdict::Accept, Verdict::Reject, Verdict::Drop, Verdict::Ignore].map(|v| Event::Verdict(k, v)),
			);
		}
		out.extend((0..CALLERS).map(Event::Remove));
		out.push(Event::Tick);
	}

	fn replay(&self, history: &[Event], cx: &mut ReplayCx) -> Result<Run, Disabled> {
		let mut run = Run::new();
		for event in history {
			// Once a rule breaks, the rest of the history only extends a reported failure.
			if cx.broken().is_some() {
				break;
			}
			match catch_unwind(AssertUnwindSafe(|| run.step(*event, cx))) {
				Ok(stepped) => stepped?,
				Err(_) => cx.rule(Err("NoPanic")),
			}
		}
		if cx.broken().is_none() {
			cx.require(run.hears(), "ConnectionsHearTheirCallers");
		}
		Ok(run)
	}

	fn invariant(&self, run: &Run) -> Result<(), &'static str> {
		for c in 0..CALLERS {
			if run.opened[c].is_some() && !run.accepted[c] || run.refused[c] && !run.denied[c] {
				return Err("AnswersFollowVerdicts");
			}
		}
		for (c, caller) in run.callers.iter().enumerate() {
			match caller.dial {
				Dial::Open if !run.accepted[c] || run.opened[c].is_none() => return Err("OpenOnlyOnceAccepted"),
				Dial::Rejected if !run.denied[c] || !run.refused[c] => return Err("RejectedOnlyOnceDenied"),
				Dial::Failed => return Err("HandshakeFails"),
				_ => {}
			}
		}
		Ok(())
	}

	fn quiet(&self, _: &Run) -> Result<(), &'static str> {
		// Time can always pass.
		Err("TickAlwaysEnabled")
	}
}

/// Every bounded history keeps the listener's memory bounded, never asks twice about a waiting or
/// answered caller, never lets a conclusion cut another answered caller off from its session, and only
/// connects callers it accepted.
#[test]
fn handshakes() {
	let coverage = klaw::history(Handshakes)
		.up_to(DEPTH)
		.cover("open", |_, run| {
			matches!(run.callers[..], [Caller { dial: Dial::Open, .. }])
		})
		.cover("rejected", |_, run| {
			run.callers.iter().any(|caller| matches!(caller.dial, Dial::Rejected))
		})
		.cover("restarted", |_, run| {
			run.opened[0].is_some()
				&& run.callers.len() == CALLERS
				&& run.sessions().any(|s| identity(&s) == run.callers[1].identity)
		})
		// Caller 0 concludes, restarts as caller 1, which the listener answers, then caller 0's
		// conclusion arrives.
		.cover("late conclusion", |_, run| run.late_admitted)
		.cover("previous bucket's cookie", |_, run| run.previous_bucket_admitted)
		.cover("expired cookie", |_, run| run.expired_cookie_ignored)
		.cover("asked again", |_, run| {
			matches!(
				run.requests[..],
				[
					Request { ticks: 0, .. },
					Request {
						ticks: 0,
						caller: 0,
						..
					},
					..
				]
			)
		})
		.cover("removed", |_, run| run.opened.iter().flatten().any(|open| open.removed))
		.check()
		.unwrap();
	assert!(coverage.stats.distinct > 30_000, "{:?}", coverage.stats);
}

/// The most callers [`Flood`] leaves waiting.
const WAITING: usize = 2;
/// The most callers [`Flood`]'s listener remembers accepting.
const ACCEPTED: usize = 2;
/// The longest witness, a caller let in after a retired one's cookies expire, takes nine events.
const FLOOD_DEPTH: usize = 9;

/// Callers that each dial once, from an address of their own, against a listener with room for
/// [`WAITING`] and [`ACCEPTED`].
struct Flood;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flooded {
	/// A caller shakes hands from the next address.
	Dial,
	/// The driver answers the caller that has waited longest.
	Answer(Verdict),
	/// The driver's oldest connection is over.
	Remove,
	/// Half a cookie bucket passes, and the listener's timer fires.
	Tick,
}

/// What the model expects of a caller the listener keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kept {
	Waiting,
	Open,
	/// Its connection ended, or it was refused and went silent.
	Retired,
	Refused,
}

struct FloodRun {
	listener: Listener,
	now: Instant,
	ticks: u32,
	dialed: u16,
	unanswered: VecDeque<Incoming>,
	/// By address: what is kept, whether it was accepted, and the tick it dialed in.
	kept: HashMap<SocketAddr, (ConnectionId, Kept, bool, u32)>,
	backlogged: bool,
	exhausted: bool,
	refused_accept: bool,
	/// Whether a caller was let in after that.
	reopened: bool,
	/// Whether an accepted caller was forgotten while they filled their limit.
	made_room: bool,
}

impl FloodRun {
	fn new() -> Self {
		let mut listener = Listener::new(Instant::ZERO, &Config::default(), seed_from_u64(1));
		listener.set_max_waiting(WAITING);
		listener.set_max_accepted(ACCEPTED);
		Self {
			listener,
			now: Instant::ZERO,
			ticks: 0,
			dialed: 0,
			unanswered: VecDeque::new(),
			kept: HashMap::new(),
			backlogged: false,
			exhausted: false,
			refused_accept: false,
			reopened: false,
			made_room: false,
		}
	}

	fn count(&self, counts: impl Fn(Kept, bool) -> bool) -> usize {
		self.kept
			.values()
			.filter(|(_, kept, accepted, _)| counts(*kept, *accepted))
			.count()
	}

	/// The reason the listener's one queued datagram refuses its caller for.
	fn refusal(&mut self) -> Option<RejectReason> {
		let mut bytes = Vec::new();
		let _transmit = self.listener.poll_transmit(&mut bytes)?;
		match handshake(&parse(&bytes)).shake_type {
			ShakeType::Rejection(code) => code.try_into().ok(),
			_ => None,
		}
	}

	fn dial(&mut self, cx: &mut ReplayCx) {
		self.dialed += 1;
		let from = SocketAddr::new(CALLER.ip(), 1000 + self.dialed);
		let seed = seed_from_u64(10 + u64::from(self.dialed));
		let (connect, induction) = Connect::new(LISTENER, from.ip(), ConnInitSettings::default(), None, seed).start();
		let mut bytes = Vec::new();
		induction.serialize(&mut bytes);
		assert!(
			self.listener
				.handle(self.now, Received::new(from, None, &bytes[..]))
				.is_none()
		);
		assert!(
			self.listener.poll_transmit(&mut bytes).is_some(),
			"an induction is answered"
		);
		let InductionStep::Concluding(_, conclusion) = connect.handle_packet(parse(&bytes), LISTENER, self.now) else {
			panic!("the caller concludes");
		};
		bytes.clear();
		conclusion.serialize(&mut bytes);
		let accepted = self.count(|_, accepted| accepted);
		let waiting = self.count(|kept, _| kept == Kept::Waiting);
		let expected = if accepted == ACCEPTED {
			self.exhausted = true;
			Some(CoreRejectReason::Resource.into())
		} else if waiting == WAITING {
			self.backlogged = true;
			Some(CoreRejectReason::Backlog.into())
		} else {
			None
		};
		match self.listener.handle(self.now, Received::new(from, None, &bytes[..])) {
			Some(ListenerEvent::Incoming(incoming)) => {
				cx.require(expected.is_none(), "NoRoomPastALimit");
				self.reopened |= self.made_room;
				self.kept.insert(from, (incoming.id, Kept::Waiting, false, self.ticks));
				self.unanswered.push_back(incoming);
			}
			_ => {
				let refusal = self.refusal();
				cx.require(expected.is_some() && refusal == expected, "RefusedOnlyAtALimit");
			}
		}
	}

	fn step(&mut self, event: Flooded, cx: &mut ReplayCx) -> Result<(), Disabled> {
		match event {
			Flooded::Dial => self.dial(cx),
			Flooded::Answer(verdict) => {
				let incoming = self.unanswered.pop_front().ok_or(Disabled)?;
				let from = incoming.remote();
				let room = self.count(|_, accepted| accepted) < ACCEPTED;
				let entry = self.kept.get_mut(&from).ok_or(Disabled)?;
				match verdict {
					Verdict::Accept => match self.listener.accept(self.now, incoming, None) {
						Ok(_) => {
							cx.require(room, "NoRoomPastALimit");
							(entry.1, entry.2) = (Kept::Open, true);
						}
						Err(error) => {
							let full = AcceptError::Refused(CoreRejectReason::Resource.into());
							cx.require(!room && error == full, "RefusedOnlyAtALimit");
							entry.1 = Kept::Refused;
							self.refused_accept = true;
						}
					},
					Verdict::Reject => {
						self.listener.reject(incoming, RejectReason::User(4000));
						entry.1 = Kept::Refused;
					}
					Verdict::Ignore => {
						self.listener.ignore(incoming);
						self.kept.remove(&from);
					}
					Verdict::Drop => return Err(Disabled),
				}
				self.refusal();
			}
			Flooded::Remove => {
				let open = self.kept.values_mut().filter(|(_, kept, ..)| *kept == Kept::Open);
				let entry = open.min_by_key(|(id, ..)| id.generation).ok_or(Disabled)?;
				entry.1 = Kept::Retired;
				self.listener.remove(entry.0);
			}
			Flooded::Tick => {
				self.now = self.now.saturating_add(TICK);
				self.ticks += 1;
				let ticks = self.ticks;
				self.listener.handle_timeout(self.now);
				self.unanswered.clear();
				// Every tick outlasts the idle timeout, and a cookie minted in a bucket's second tick
				// expires a tick sooner than one from its first.
				let full = self.count(|_, accepted| accepted) == ACCEPTED;
				let mut forgotten = false;
				self.kept.retain(|_, (_, kept, accepted, dialed)| {
					if *kept == Kept::Waiting {
						return false;
					}
					*kept = Kept::Retired;
					let stays = ticks < (*dialed / 2 + 2) * 2;
					forgotten |= !stays && *accepted;
					stays
				});
				self.made_room |= full && forgotten;
			}
		}
		// The listener keeps exactly the callers it should: no live or retired one is evicted for
		// another address.
		let kept = self.listener.callers.iter().flat_map(|(from, address)| {
			address.all().map(|caller| {
				let kept = match caller.stage {
					api::Stage::Waiting => Kept::Waiting,
					api::Stage::Open => Kept::Open,
					api::Stage::Retired => Kept::Retired,
					api::Stage::Refused => Kept::Refused,
				};
				(*from, (kept, caller.accepted))
			})
		});
		let expected = self
			.kept
			.iter()
			.map(|(from, (_, kept, accepted, _))| (*from, (*kept, *accepted)));
		cx.require(
			kept.collect::<HashMap<_, _>>() == expected.collect::<HashMap<_, _>>(),
			"KeepsExactlyItsCallers",
		);
		let bounded = catch_unwind(AssertUnwindSafe(|| self.listener.assert_bounded()));
		cx.require(bounded.is_ok(), "Bounded");
		Ok(())
	}
}

impl History for Flood {
	type Event = Flooded;
	type Observation = FloodRun;

	fn events(&self, _: &[Flooded], _: &FloodRun, out: &mut Vec<Flooded>) {
		out.push(Flooded::Dial);
		out.extend([Verdict::Accept, Verdict::Reject, Verdict::Ignore].map(Flooded::Answer));
		out.extend([Flooded::Remove, Flooded::Tick]);
	}

	fn replay(&self, history: &[Flooded], cx: &mut ReplayCx) -> Result<FloodRun, Disabled> {
		let mut run = FloodRun::new();
		for event in history {
			if cx.broken().is_some() {
				break;
			}
			match catch_unwind(AssertUnwindSafe(|| run.step(*event, cx))) {
				Ok(stepped) => stepped?,
				Err(_) => cx.rule(Err("NoPanic")),
			}
		}
		Ok(run)
	}

	fn invariant(&self, _: &FloodRun) -> Result<(), &'static str> {
		Ok(())
	}

	fn quiet(&self, _: &FloodRun) -> Result<(), &'static str> {
		// Time can always pass.
		Err("TickAlwaysEnabled")
	}
}

/// However many addresses call, unanswered callers fill only their own limit, the listener refuses
/// one only at a limit, and every live or retired caller stays until its own deadline.
#[test]
fn floods() {
	klaw::history(Flood)
		.up_to(FLOOD_DEPTH)
		.cover("waiting limit", |_, run| run.backlogged)
		.cover("waiting limit beside a connection", |_, run| {
			run.backlogged && run.count(|kept, _| kept == Kept::Open) == 1
		})
		.cover("accepted limit", |_, run| run.exhausted)
		.cover("accepted limit held by retired callers", |_, run| {
			run.exhausted && run.count(|kept, accepted| kept == Kept::Retired && accepted) == ACCEPTED
		})
		.cover("accepting past the limit", |_, run| run.refused_accept)
		.cover("room once cookies expire", |_, run| run.reopened)
		.check()
		.unwrap();
}
