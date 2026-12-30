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
