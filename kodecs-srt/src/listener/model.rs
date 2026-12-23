//! Replays every bounded history of a real [`MultiplexListener`] or [`Listener`] and the [`Connect`]
//! callers dialing it from one address: inductions, conclusions delivered late, again, or never, a
//! caller restarting with a new identity, SYN-cookie bucket ticks, the driver's access verdicts in
//! any order, and the connections it removes.

use std::panic::{AssertUnwindSafe, catch_unwind};

use klaw::{Disabled, History};
use rand::{SeedableRng, rngs::StdRng};

use crate::protocol::pending_connection::connect::{
	ConclusionStep, ConclusionWait, Connect, InductionStep, InductionWait,
};

use super::{
	accept::{AcceptError, ConnectionId, Incoming, Listener, ListenerEvent},
	*,
};
use crate::conn::{Config, Connection, Received};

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
	/// The driver drops the request: the old API refuses the caller, and the new one leaves it
	/// waiting until it goes silent.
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
#[expect(clippy::large_enum_variant, reason = "a test")]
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

/// The API a driver runs the listener through.
enum Api {
	Old(MultiplexListener),
	New {
		listener: Listener,
		/// The callers waiting for a verdict.
		waiting: HashMap<SessionId, Incoming>,
		connections: HashMap<ConnectionId, Connection>,
	},
}

impl Api {
	fn engine(&mut self) -> &mut MultiplexListener {
		match self {
			Self::Old(listener) => listener,
			Self::New { listener, .. } => &mut listener.inner,
		}
	}
}

/// One access request.
struct Request {
	id: SessionId,
	/// The caller it asks about.
	caller: usize,
	answered: bool,
	/// The tick it was asked in, which its caller's session does not outlive.
	ticks: u32,
}

/// The connection the driver holds to a caller.
#[derive(Clone, Copy)]
struct Opened {
	id: SessionId,
	socket: SocketId,
	/// The tick its caller was last heard in.
	ticks: u32,
	removed: bool,
}

/// A replayed history: the listener, its callers, and what the driver saw.
struct Run {
	api: Api,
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
	/// Which callers the driver rejected or dropped.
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
	/// The first rule a step broke.
	broken: Option<&'static str>,
}

impl Run {
	fn new(old: bool) -> Self {
		let rng = &mut StdRng::seed_from_u64(1);
		Self {
			api: if old {
				Api::Old(MultiplexListener::new(
					Instant::ZERO,
					LISTENER,
					ConnInitSettings::default(),
					rng,
				))
			} else {
				Api::New {
					listener: Listener::new(Instant::ZERO, &Config::default(), rng),
					waiting: HashMap::new(),
					connections: HashMap::new(),
				}
			},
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
			broken: None,
		}
	}

	fn break_rule(&mut self, rule: &'static str) {
		self.broken.get_or_insert(rule);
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
	fn sessions(&self) -> impl Iterator<Item = &Session> {
		let engine = match &self.api {
			Api::Old(listener) => listener,
			Api::New { listener, .. } => &listener.inner,
		};
		engine
			.callers
			.get(&CALLER)
			.into_iter()
			.flat_map(|address| &address.slots)
			.filter_map(|slot| match slot {
				Slot::Live(session) => Some(&**session),
				Slot::Retired { .. } => None,
			})
	}

	/// The session each answered caller other than `sender` reaches, by the probe that does.
	fn held(&mut self, sender: usize) -> Vec<(SessionId, Packet)> {
		let probes: Vec<_> = self.probes.iter().filter(|(c, _)| *c != sender).cloned().collect();
		probes
			.into_iter()
			.filter_map(|(_, probe)| Some((self.api.engine().route(CALLER, &probe)?.id, probe)))
			.collect()
	}

	fn step(&mut self, event: Event) -> Result<(), Disabled> {
		match event {
			Event::Induce(c) if c == self.callers.len() => {
				let connect = Connect::new(
					LISTENER,
					CALLER.ip(),
					ConnInitSettings::default(),
					None,
					&mut StdRng::seed_from_u64(10 + c as u64),
				);
				let identity = (connect.local_sockid, connect.starting_send_seqnum);
				let (connect, (induction, _)) = connect.start();
				self.callers.push(Caller {
					identity,
					induction: induction.clone(),
					dial: Dial::Induction(connect),
				});
				self.deliver(induction);
			}
			Event::Induce(c) if c < self.callers.len() => self.deliver(self.callers[c].induction.clone()),
			Event::Conclude(k) if k < self.conclusions.len() => {
				let (sender, conclusion, minted) = self.conclusions[k].clone();
				let held = self.held(sender);
				let late = (sender + 1..self.callers.len()).any(|newer| self.answered(newer));
				let requests = self.requests.len();
				// With nothing remembered at the address, only the cookie can refuse it.
				let unknown = !self.api.engine().callers.contains_key(&CALLER);
				self.deliver(conclusion);
				let admitted = self.requests.len() > requests;
				let now = self.now;
				let engine = self.api.engine();
				let age = engine.bucket(now) - engine.bucket(minted);
				self.previous_bucket_admitted |= admitted && age == 1;
				self.expired_cookie_ignored |= unknown && !admitted && age >= 2;
				self.late_admitted |= late && admitted;
				// Each caller has its own session, so a conclusion, however late and from whichever
				// caller, leaves every other caller the listener answered reaching its own.
				for (id, probe) in held {
					if self.api.engine().route(CALLER, &probe).map(|s| s.id) != Some(id) {
						self.break_rule("ConclusionDisplacesAnsweredCaller");
					}
				}
			}
			Event::Verdict(k, verdict) if self.requests.get(k).is_some_and(|request| !request.answered) => {
				let request = &mut self.requests[k];
				request.answered = true;
				let (id, caller, lives) = (request.id, request.caller, request.ticks == self.ticks);
				if lives {
					self.waiting[caller] = verdict == Verdict::Drop && matches!(self.api, Api::New { .. });
				}
				match verdict {
					Verdict::Accept => self.accepted[caller] = true,
					Verdict::Reject | Verdict::Drop => self.denied[caller] = true,
					Verdict::Ignore => {}
				}
				self.answer_request(id, verdict, lives);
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
				match &mut self.api {
					Api::Old(_) => self.drive(Input::Failure(ResultOf::DelegatePacket(id))),
					Api::New {
						listener, connections, ..
					} => {
						connections.retain(|connection, _| connection.0 != id);
						listener.remove(ConnectionId(id));
					}
				}
			}
			Event::Tick => {
				self.now = self.now.saturating_add(TICK);
				self.ticks += 1;
				self.waiting = [false; CALLERS];
				let now = self.now;
				match &mut self.api {
					Api::Old(_) => self.drive(Input::Timer),
					Api::New { listener, .. } => {
						listener.handle_timeout(now);
						assert!(listener.poll_timeout().is_none_or(|at| at > now), "it spins");
					}
				}
				let listener = self.api.engine();
				if catch_unwind(AssertUnwindSafe(|| listener.assert_bounded(now))).is_err() {
					self.break_rule("Bounded");
				}
			}
			_ => return Err(Disabled),
		}
		Ok(())
	}

	/// Hand the listener a datagram from [`CALLER`].
	fn deliver(&mut self, packet: Packet) {
		let now = self.now;
		let Api::New {
			listener,
			waiting,
			connections,
		} = &mut self.api
		else {
			return self.drive(Input::Packet(Ok((packet, CALLER))));
		};
		let mut bytes = Vec::new();
		packet.serialize(&mut bytes);
		match listener.handle(now, Received::new(CALLER, None, &bytes[..])) {
			Some(ListenerEvent::Incoming(incoming)) => {
				assert_eq!(incoming.remote(), CALLER);
				let id = incoming.id;
				waiting.insert(id, incoming);
				let session = listener.inner.session(id, now).expect("it waits");
				let caller = session.caller;
				self.asked(id, self.caller(caller));
			}
			Some(ListenerEvent::Connection(id, received)) => {
				if let Some(connection) = connections.get_mut(&id) {
					connection.handle(now, received);
				}
			}
			None => {}
		}
		self.answer_new();
	}

	/// Pass the driver's `verdict` on, for a caller that `lives` or went silent since.
	fn answer_request(&mut self, id: SessionId, verdict: Verdict, lives: bool) {
		let now = self.now;
		let Api::New {
			listener,
			waiting,
			connections,
		} = &mut self.api
		else {
			let response = match verdict {
				Verdict::Accept => AccessControlResponse::Accepted(None),
				Verdict::Reject => AccessControlResponse::Rejected(RejectReason::User(4000)),
				Verdict::Drop => AccessControlResponse::Dropped,
				Verdict::Ignore => return self.drive(Input::Failure(ResultOf::RequestAccess(id))),
			};
			return self.drive(Input::AccessResponse(Some((id, response))));
		};
		let incoming = waiting.remove(&id).expect("a token for each request");
		match verdict {
			Verdict::Accept => match listener.accept(now, incoming, None) {
				Ok((id, mut connection)) => {
					let mut bytes = Vec::new();
					let sent = connection.poll_transmit(now, u64::MAX, 1, &mut bytes);
					connections.insert(id, connection);
					if !lives || sent.is_none() {
						return self.break_rule("AcceptsAWaitingCaller");
					}
					let response = Packet::parse(&mut &bytes[..], false).expect("a valid packet");
					self.opened(id.0, response);
				}
				Err(AcceptError::Expired) if !lives => {}
				Err(_) => self.break_rule("AcceptsAWaitingCaller"),
			},
			Verdict::Reject => listener.reject(incoming, RejectReason::User(4000)),
			Verdict::Ignore => listener.ignore(incoming),
			Verdict::Drop => drop(incoming),
		}
		self.answer_new();
	}

	/// Send everything a [`Listener`] has to.
	fn answer_new(&mut self) {
		let mut bytes = Vec::new();
		loop {
			let Api::New { listener, .. } = &mut self.api else {
				return;
			};
			let Some(transmit) = listener.poll_transmit(&mut bytes) else {
				return;
			};
			assert_eq!(transmit.remote, CALLER);
			let packet = Packet::parse(&mut &bytes[..], false).expect("a valid packet");
			match handshake(&packet).shake_type {
				ShakeType::Rejection(_) => self.refused(packet),
				_ => self.answer(packet),
			}
		}
	}

	/// The listener asked the driver about `caller`.
	fn asked(&mut self, id: SessionId, caller: usize) {
		if self.answered(caller) {
			self.break_rule("AnsweredCallerAskedAgain");
		}
		if std::mem::replace(&mut self.waiting[caller], true) {
			self.break_rule("WaitingCallerAskedAgain");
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
	fn opened(&mut self, id: SessionId, response: Packet) {
		let caller = self.addressee(&response);
		let shake = handshake(&response);
		if shake.shake_type != ShakeType::Conclusion {
			self.break_rule("ResponseComesFirst");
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
		let (now, ticks) = (self.now, self.ticks);
		let Api::New { listener, .. } = &mut self.api else {
			return true;
		};
		self.opened.into_iter().flatten().all(|open| {
			let mut bytes = Vec::new();
			keepalive(open.socket).serialize(&mut bytes);
			let unsolicited = listener.stats().rx_unsolicited;
			let heard = listener.handle(now, Received::new(CALLER, None, &bytes[..]));
			let dropped = listener.stats().rx_unsolicited - unsolicited;
			if open.removed || open.ticks < ticks {
				heard.is_none() && dropped == 1
			} else {
				matches!(heard, Some(ListenerEvent::Connection(id, _)) if id.0 == open.id) && dropped == 0
			}
		})
	}

	/// Run a [`MultiplexListener`] from `input` until it waits, as a driver whose every action
	/// succeeds.
	fn drive(&mut self, mut input: Input) {
		loop {
			let action = self.api.engine().handle_input(self.now, input);
			let next = NextInputContext::for_action(&action);
			match action {
				Action::SendPacket((packet, to)) => {
					assert_eq!(to, CALLER);
					self.answer(packet);
				}
				Action::RequestAccess(id, request) => {
					let caller = self
						.callers
						.iter()
						.position(|caller| caller.identity.0 == request.remote_socket_id)
						.expect("only the model's callers conclude");
					self.asked(id, caller);
				}
				Action::RejectConnection(_, _, (packet, _)) => self.refused(packet),
				Action::OpenConnection(id, opened) => {
					let (response, _) = opened.0.expect("a response");
					self.opened(id, response);
				}
				Action::DelegatePacket(..) | Action::DropConnection(_) | Action::UpdateStatistics(_) => {}
				Action::WaitForInput | Action::Close => return,
			}
			input = next.input_from(Ok::<(), ()>(()));
		}
	}

	/// Hand the live caller the listener's datagram.
	fn answer(&mut self, packet: Packet) {
		let c = self.callers.len() - 1;
		let now = self.now;
		let caller = &mut self.callers[c];
		caller.dial = match std::mem::replace(&mut caller.dial, Dial::Failed) {
			Dial::Induction(connect) => match connect.handle_packet(Ok((packet, LISTENER)), now) {
				InductionStep::Concluding(connect, (conclusion, _)) => {
					self.conclusions.push((c, conclusion, now));
					Dial::Conclusion(connect)
				}
				InductionStep::Pending(connect) | InductionStep::NotHandled(connect, _) => Dial::Induction(connect),
				InductionStep::Failure(_) => Dial::Failed,
			},
			Dial::Conclusion(connect) => match connect.handle_packet(Ok((packet, LISTENER)), now) {
				ConclusionStep::Connected(_) => Dial::Open,
				ConclusionStep::Rejected(_) => Dial::Rejected,
				ConclusionStep::Pending(connect) | ConclusionStep::NotHandled(connect, _) => Dial::Conclusion(connect),
				ConclusionStep::Failure(_) => Dial::Failed,
			},
			done => done,
		};
	}
}

fn handshake(packet: &Packet) -> &HandshakeControlInfo {
	match packet {
		Packet::Control(ControlPacket {
			control_type: ControlTypes::Handshake(shake),
			..
		}) => shake,
		packet => panic!("expected a handshake, got {packet:?}"),
	}
}

fn keepalive(dest_sockid: SocketId) -> Packet {
	Packet::Control(ControlPacket {
		timestamp: TimeStamp::MIN,
		dest_sockid,
		control_type: ControlTypes::KeepAlive,
	})
}

/// Histories of a [`MultiplexListener`] if `old`, or else a [`Listener`].
struct Handshakes {
	old: bool,
}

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

	fn replay(&self, history: &[Event]) -> Result<Run, Disabled> {
		let mut run = Run::new(self.old);
		for event in history {
			// Once a rule breaks, the rest of the history only extends a reported failure.
			if run.broken.is_some() {
				break;
			}
			match catch_unwind(AssertUnwindSafe(|| run.step(*event))) {
				Ok(stepped) => stepped?,
				Err(_) => run.break_rule("NoPanic"),
			}
		}
		if !run.hears() {
			run.break_rule("ConnectionsHearTheirCallers");
		}
		Ok(run)
	}

	fn invariant(&self, run: &Run) -> Result<(), &'static str> {
		if let Some(rule) = run.broken {
			return Err(rule);
		}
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
fn check(old: bool) {
	let coverage = klaw::history(Handshakes { old }, DEPTH)
		.cover("open", |_, run| {
			matches!(run.callers[..], [Caller { dial: Dial::Open, .. }])
		})
		.cover("rejected", |_, run| {
			run.callers.iter().any(|caller| matches!(caller.dial, Dial::Rejected))
		})
		.cover("restarted", |_, run| {
			run.opened[0].is_some()
				&& run.callers.len() == CALLERS
				&& run.sessions().any(|s| s.caller == run.callers[1].identity)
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

#[test]
fn handshakes() {
	check(false);
}

#[test]
fn handshakes_through_the_old_api() {
	check(true);
}
