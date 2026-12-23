//! What a listener remembers of its callers.

use std::{collections::BTreeSet, net::SocketAddr, time::Duration};

use super::ConnectionId;
use crate::{
	Instant,
	packet::{Packet, SeqNumber, SocketId},
	protocol::pending_connection::listen::{AccessControlWait, Listen},
};

/// The callers at one address, and when the listener next checks them.
#[derive(Debug)]
pub(super) struct Address {
	/// At most [`CALLERS_PER_ADDRESS`](super::CALLERS_PER_ADDRESS), none of them twice.
	pub(super) slots: Vec<Slot>,
	/// When its entry in [`Listener::deadlines`](super::Listener) comes due: no later than any slot's
	/// deadline. A live session's deadline moves with every packet, so the entry stays put until
	/// it comes due, and only then moves to the earliest deadline left.
	pub(super) wake: Instant,
}

impl Address {
	/// Bring `from`'s entry in `deadlines` in line with its slots at `now`, removing it with the
	/// last one.
	pub(super) fn arm(
		&mut self,
		from: SocketAddr,
		now: Instant,
		idle: Duration,
		deadlines: &mut BTreeSet<(Instant, SocketAddr)>,
	) {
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
pub(super) type Caller = (SocketId, SeqNumber);

/// What the listener remembers of one caller at an address.
#[derive(Debug)]
pub(super) enum Slot {
	/// Its session, until its peer goes silent, its connection drops, or newer refusals push a
	/// refused one out. Boxed, since most of the callers in a flood are retired ones.
	Live(Box<Session>),
	/// An ended session's caller the listener answered, until its cookie expires, so a late
	/// copy of its conclusion can't open the session again.
	Retired {
		/// The generation of its session's [`ConnectionId`].
		generation: u64,
		caller: Caller,
		until: Instant,
	},
}

impl Slot {
	pub(super) fn caller(&self) -> Caller {
		match self {
			Self::Live(session) => session.caller,
			Self::Retired { caller, .. } => *caller,
		}
	}

	pub(super) fn generation(&self) -> u64 {
		match self {
			Self::Live(session) => session.id.generation,
			Self::Retired { generation, .. } => *generation,
		}
	}

	/// End its session, returning whether the caller is still remembered: only while its cookie
	/// is accepted, and only if the listener answered it. One that never opened can start over
	/// with the same conclusion, since nothing was sent under its keys.
	pub(super) fn end(&mut self, now: Instant) -> bool {
		if let Self::Live(session) = self {
			if !session.state.retires() {
				return false;
			}
			*self = Self::Retired {
				generation: session.id.generation,
				caller: session.caller,
				until: session.cookie_expiry,
			};
		}
		matches!(self, Self::Retired { until, .. } if now < *until)
	}

	/// When a session's peer has been silent for `idle`, or has waited that long for an answer however
	/// often it asks, or a retired caller's cookies expire.
	pub(super) fn deadline(&self, idle: Duration) -> Instant {
		#[cfg(test)]
		super::test::VISITS.set(super::test::VISITS.get() + 1);
		match self {
			Self::Live(session) => {
				let since = session.since();
				since.saturating_add(idle)
			}
			Self::Retired { until, .. } => *until,
		}
	}
}

#[derive(Debug)]
pub(super) struct Session {
	pub(super) local_sockid: SocketId,
	pub(super) caller: Caller,
	pub(super) cookie: i32,
	/// When the cookie this session was opened with stops being accepted.
	pub(super) cookie_expiry: Instant,
	pub(super) id: ConnectionId,
	pub(super) state: State,
	/// When the peer last sent a packet.
	pub(super) last_seen: Instant,
}

impl Session {
	/// When its idle timeout began: when the peer was last heard from, or when it began waiting for an
	/// answer, however often it has asked since.
	pub(super) fn since(&self) -> Instant {
		match &self.state {
			State::Waiting(listen) => listen.arrived(),
			State::Refused(_) | State::Open => self.last_seen,
		}
	}
}

/// The handshakes are boxed, so an open session costs none of their memory.
#[derive(Debug)]
pub(super) enum State {
	/// The caller waits for the application's answer.
	Waiting(Box<Listen<AccessControlWait>>),
	/// It was refused, and is sent this again each time it concludes.
	Refused(Box<Packet>),
	/// The application holds its connection.
	Open,
}

impl State {
	/// Whether its caller is remembered once it ends: it was answered, so a late copy of its
	/// conclusion must not open it again. One that never was can start over.
	pub(super) fn retires(&self) -> bool {
		matches!(self, Self::Refused(_) | Self::Open)
	}
}
