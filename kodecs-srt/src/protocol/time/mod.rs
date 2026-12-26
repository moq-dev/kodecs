mod base;
mod rtt;
mod timer;

pub(crate) use base::*;
pub(crate) use rtt::*;
pub(crate) use timer::*;

use std::{cmp::max, time::Duration};

use crate::{Instant, packet::TimeSpan};

/// How far a receiver's estimate of our clock may be off, allowed for at sender close.
pub(crate) const DRIFT_DEVIATION_TOLERANCE: TimeSpan = TimeSpan::from_millis(5);

//   The recommended granularity of their periods is microseconds. The
//   system time is queried after each time bounded UDP receiving (there
//   will be additional necessary data processing time if a UDP packet is
//   received) to check if any of the ACK, NAK, or EXP event should be
//   triggered. The timeout value of UDP receiving should be at least SYN.
#[derive(Debug)]
pub(crate) struct Timers {
	snd: Timer,
	credit: u32,
	/// Work left from the previous turn. Only a backlog can earn catch-up credit.
	backlog: u32,

	//   ACK is used to trigger an acknowledgement (ACK). Its period is set by
	//   the congestion control module. However, UDT will send an ACK no
	//   longer than every 0.01 second, even though the congestion control
	//   does not need timer-based ACK. Here, 0.01 second is defined as the
	//   SYN time, or synchronization time, and it affects many of the other
	//   timers used in UDT.
	full_ack: Timer,

	//   NAK is used to trigger a negative acknowledgement (NAK). Its period
	//   is dynamically updated to 4 * RTT_+ RTTVar + SYN, where RTTVar is the
	//   variance of RTT samples.
	nak: Timer,

	peer_idle: Timer,
}

impl Timers {
	pub(crate) const SYN: Duration = Duration::from_millis(10);
	/// One live slot from #448. Six 1316-byte packets every 25 ms fit
	/// the 50 ms queue in `live_slots_fit_a_shallow_queue` with room for repairs.
	pub(crate) const BURST: u32 = 6;

	pub(crate) fn new(now: Instant, peer_idle_timeout: Duration, rtt: &Rtt, period: Duration) -> Self {
		Self {
			snd: Timer::new(now, period),
			credit: Self::BURST,
			backlog: 0,
			full_ack: Timer::new(now, Self::SYN),
			nak: Timer::new(now, Self::nak_period(rtt)),
			peer_idle: Timer::new(now, peer_idle_timeout),
		}
	}

	/// With a backlog, wake for a batch. A driver already awake for
	/// other reasons can spend partial credit sooner.
	pub(crate) fn next_snd(&self, now: Instant, burst: u32) -> Instant {
		if self.credit > 0 {
			now
		} else {
			self.snd.after(burst.clamp(1, Self::BURST))
		}
	}

	pub(crate) fn advance_snd(&mut self, now: Instant, ready: u32) {
		// A 250 Hz kernel timer can wake a busy driver 4 ms late.
		// Recover at most that tick, and only for work already waiting.
		// Fresh work after idle can spend at most one live slot.
		let outstanding = self.backlog.min(ready);
		self.backlog = ready;
		if let Some(n) = self.snd.check_expired(now) {
			let tick = self.snd.periods_in(Duration::from_millis(4));
			self.credit = self.credit.saturating_add(n).min(tick.max(Self::BURST));
		}
		self.credit = self.credit.min(outstanding.max(Self::BURST));
	}

	/// An ACK or a single poll can remove many repairs without spending
	/// a token. Their catch-up credit cannot transfer to fresh work.
	pub(crate) fn trim_snd(&mut self, ready: u32) {
		self.backlog = self.backlog.min(ready);
		self.credit = self.credit.min(self.backlog.max(Self::BURST));
	}

	pub(crate) fn can_send(&self) -> bool {
		self.credit > 0
	}

	pub(crate) fn sent(&mut self) {
		self.credit -= 1;
		self.backlog = self.backlog.saturating_sub(1);
	}

	pub(crate) fn next_full_ack(&self) -> Instant {
		self.full_ack.next_instant()
	}

	pub(crate) fn next_nak(&self) -> Instant {
		self.nak.next_instant()
	}

	pub(crate) fn next_peer_idle(&self) -> Instant {
		self.peer_idle.next_instant()
	}

	pub(crate) fn check_full_ack(&mut self, now: Instant) -> Option<u32> {
		self.full_ack.check_expired(now)
	}

	pub(crate) fn check_nak(&mut self, now: Instant) -> Option<u32> {
		self.nak.check_expired(now)
	}

	pub(crate) fn peer_idle_expired(&self, now: Instant) -> bool {
		now >= self.peer_idle.next_instant()
	}

	pub(crate) fn update_snd_period(&mut self, period: Duration) {
		self.snd.set_period(period)
	}

	pub(crate) fn update_rtt(&mut self, rtt: &Rtt) {
		self.nak.set_period(Self::nak_period(rtt));
	}

	pub(crate) fn peer_received(&mut self, now: Instant) {
		self.peer_idle.reset(now);
	}

	fn nak_period(rtt: &Rtt) -> Duration {
		max(
			(rtt.mean_as_duration() + 4 * rtt.variance_as_duration()) / 2,
			Duration::from_millis(20),
		)
	}
}

#[cfg(test)]
mod test;
