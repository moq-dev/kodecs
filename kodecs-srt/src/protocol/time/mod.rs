//! The clocks of a connection, which the core keeps.

use std::time::Duration;

use crate::{Instant, api, packet::TimeStamp};

pub(crate) use crate::api::{Base as TimeBase, Rtt, Timer};

impl TimeBase {
	pub(crate) fn new(start_time: Instant) -> Self {
		Self::at(start_time, TimeStamp(0))
	}

	/// The clock that reads `ts` at `now`.
	pub(crate) fn at(now: Instant, ts: TimeStamp) -> Self {
		Self {
			at: now.nanos(),
			stamp: ts.0,
		}
	}
}

impl Rtt {
	/// The estimate before any sample, from the handshake's `rtt`.
	pub(crate) fn initial(rtt: Duration) -> Self {
		api::guess(rtt.as_nanos())
	}
}

/// The timers of `draft-gg-udt-03`: SND paces the sender, ACK and NAK tell the peer what arrived, and
/// EXP ends a connection whose peer fell silent.
pub(crate) struct Timers {
	pub(crate) snd: api::Pacer,
	pub(crate) full_ack: Timer,
	/// Its period follows the round trip.
	pub(crate) nak: Timer,
	pub(crate) peer_idle: Timer,
}

impl Timers {
	pub(crate) const SYN: Duration = Duration::from_millis(10);

	pub(crate) fn new(now: Instant, peer_idle_timeout: Duration, rtt: Rtt, period: Duration) -> Self {
		let timer = |period| Timer::new(now.nanos(), period);
		Self {
			snd: api::Pacer::new(now.nanos(), period.as_nanos()),
			full_ack: timer(Self::SYN.as_nanos()),
			nak: timer(api::nak_period(rtt)),
			peer_idle: timer(peer_idle_timeout.as_nanos()),
		}
	}

	pub(crate) fn update_rtt(&mut self, rtt: Rtt) {
		self.nak.set_period(api::nak_period(rtt));
	}
}

#[cfg(test)]
mod test;
