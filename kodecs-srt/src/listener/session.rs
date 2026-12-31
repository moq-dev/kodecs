//! What a listener remembers of its callers.

use std::{fmt, time::Duration};

use crate::{
	Instant, api,
	packet::{Packet, SeqNumber, SocketId},
	protocol::pending_connection::listen::{AccessControlWait, Listen},
};

/// A caller's handshake identity: its socket id and initial sequence number.
pub(super) type Caller = (SocketId, SeqNumber);

/// What the listener answers a caller with that has no connection. Boxed, so an open session costs
/// none of its memory.
#[derive(Debug)]
pub(super) enum Held {
	/// The caller waits for the application's answer.
	Waiting(Box<Listen<AccessControlWait>>),
	/// It was refused, and is sent this again each time it concludes.
	Refused(Box<Packet>),
}

/// How many callers count toward each of the listener's limits. Refused callers count toward neither,
/// before or after they retire, since `max_refused` bounds them.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Tally {
	/// Waiting for the application's answer.
	pub(super) waiting: usize,
	/// Accepted, and either open or retired.
	pub(super) accepted: usize,
}

/// The callers at one address. [`api::Callers`] decides who they are and how long they stay.
pub(super) struct Address {
	callers: api::Callers,
	/// By the generation of their sessions.
	held: Vec<(u64, Held)>,
}

impl Address {
	pub(super) fn new(idle: Duration) -> Self {
		Self {
			callers: api::Callers::new(idle.as_nanos()),
			held: Vec::new(),
		}
	}

	pub(super) fn all(&self) -> impl Iterator<Item = api::Caller> {
		let (one, two) = self.callers.all();
		one.into_iter().chain(two)
	}

	pub(super) fn tally(&self) -> Tally {
		let mut tally = Tally::default();
		for caller in self.all() {
			match caller.stage {
				api::Stage::Waiting => tally.waiting += 1,
				_ => tally.accepted += usize::from(caller.accepted),
			}
		}
		tally
	}

	pub(super) fn is_empty(&self) -> bool {
		self.callers.is_empty()
	}

	/// When to check it next: no later than any caller's deadline.
	pub(super) fn wake(&self) -> Instant {
		Instant::from_nanos(self.callers.wake())
	}

	pub(super) fn admits(&self, (socket, sequence): Caller) -> bool {
		self.callers.admits(socket.0, sequence.as_raw())
	}

	/// Takes an admitted caller, and what to answer it with.
	pub(super) fn add(&mut self, now: Instant, caller: api::Caller, held: Held) {
		self.visit();
		if self.callers.add(caller, now.nanos()) {
			self.held.push((caller.generation, held));
		}
		self.visit();
	}

	/// The generation and stage of the live caller a packet comes from.
	pub(super) fn hear(&mut self, now: Instant, source: api::Source) -> Option<(u64, api::Stage)> {
		self.callers.hear(source, now.nanos())
	}

	/// What a refused caller is told.
	pub(super) fn refusal(&self, generation: u64) -> Option<&Packet> {
		self.held.iter().find_map(|(of, held)| match held {
			Held::Refused(packet) if *of == generation => Some(&**packet),
			_ => None,
		})
	}

	/// The handshake of a caller that waits for an answer, which [`answer`](Self::answer) has to follow,
	/// and when it was last heard.
	pub(super) fn waiting(&mut self, generation: u64) -> Option<(Listen<AccessControlWait>, Instant)> {
		let seen = self.all().find(|caller| caller.generation == generation)?.seen;
		let waits = |(of, held): &(u64, Held)| *of == generation && matches!(held, Held::Waiting(_));
		let index = self.held.iter().position(waits)?;
		match self.held.swap_remove(index).1 {
			Held::Waiting(listen) => Some((*listen, Instant::from_nanos(seen))),
			Held::Refused(_) => None,
		}
	}

	/// Opens a waiting caller's connection, or keeps the refusal it is told.
	pub(super) fn answer(&mut self, generation: u64, refusal: Option<Packet>) {
		if self.callers.answer(generation, refusal.is_none())
			&& let Some(refusal) = refusal
		{
			self.held.push((generation, Held::Refused(Box::new(refusal))));
		}
	}

	/// End the sessions whose peers have been silent for the idle timeout, and forget the retired
	/// callers whose cookies have expired.
	pub(super) fn expire(&mut self, now: Instant) {
		self.change(|callers| callers.expire(now.nanos()));
	}

	/// End a session. Its caller stays until its cookie expires, if it was answered.
	pub(super) fn end(&mut self, now: Instant, generation: u64) {
		self.change(|callers| callers.end(generation, now.nanos()));
	}

	/// Forget a caller that was refused.
	pub(super) fn evict(&mut self, now: Instant, generation: u64) {
		self.change(|callers| callers.evict(generation, now.nanos()));
	}

	fn change(&mut self, change: impl FnOnce(&mut api::Callers)) {
		self.visit();
		change(&mut self.callers);
		self.visit();
		let (one, two) = self.callers.all();
		let answers = |slot: Option<api::Caller>, generation| {
			slot.is_some_and(|caller| {
				caller.generation == generation && matches!(caller.stage, api::Stage::Waiting | api::Stage::Refused)
			})
		};
		self.held
			.retain(|(generation, _)| answers(one, *generation) || answers(two, *generation));
	}

	/// Counts a look at each caller's deadline.
	fn visit(&self) {
		#[cfg(test)]
		super::test::VISITS.set(super::test::VISITS.get() + self.all().count());
	}

	/// Panics if an answer is kept for another caller than those it is for.
	#[cfg(any(test, feature = "fuzz"))]
	pub(super) fn assert_held(&self) {
		let mut held: Vec<_> = self
			.held
			.iter()
			.map(|(generation, held)| (*generation, matches!(held, Held::Waiting(_))))
			.collect();
		let mut answers: Vec<_> = self
			.all()
			.filter_map(|caller| match caller.stage {
				api::Stage::Waiting => Some((caller.generation, true)),
				api::Stage::Refused => Some((caller.generation, false)),
				api::Stage::Open | api::Stage::Retired => None,
			})
			.collect();
		held.sort_unstable();
		answers.sort_unstable();
		assert_eq!(held, answers, "an answer for each caller without a connection");
	}
}

impl fmt::Debug for Address {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		f.debug_struct("Address")
			.field("callers", &self.callers.all())
			.field("held", &self.held)
			.field("wake", &self.wake())
			.finish()
	}
}

/// When its idle timeout began, if it has one: when the peer was last heard from, or when it began
/// waiting for an answer, however often it has asked since.
#[cfg(any(test, feature = "fuzz"))]
pub(super) fn since(caller: &api::Caller) -> Option<Instant> {
	match caller.stage {
		api::Stage::Waiting => Some(Instant::from_nanos(caller.arrived)),
		api::Stage::Refused | api::Stage::Open => Some(Instant::from_nanos(caller.seen)),
		api::Stage::Retired => None,
	}
}
