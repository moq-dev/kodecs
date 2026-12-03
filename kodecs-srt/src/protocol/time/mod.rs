mod base;
mod rtt;
mod timer;

pub(crate) use base::*;
pub(crate) use rtt::*;
pub(crate) use timer::*;

use std::{
	cmp::{max, min},
	time::Duration,
};

use crate::Instant;

//   The recommended granularity of their periods is microseconds. The
//   system time is queried after each time bounded UDP receiving (there
//   will be additional necessary data processing time if a UDP packet is
//   received) to check if any of the ACK, NAK, or EXP event should be
//   triggered. The timeout value of UDP receiving should be at least SYN.
#[derive(Debug)]
pub(crate) struct Timers {
	snd: Timer,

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

	statistics: Timer,
}

impl Timers {
	pub(crate) const SYN: Duration = Duration::from_millis(10);

	pub(crate) fn new(now: Instant, statistics_interval: Duration, peer_idle_timeout: Duration) -> Self {
		let nak = Self::nak_period(&Rtt::default());
		Self {
			snd: Timer::new(now, Duration::from_millis(1)),
			full_ack: Timer::new(now, Self::SYN),
			nak: Timer::new(now, nak),
			peer_idle: Timer::new(now, peer_idle_timeout),
			// this isn't in the spec, but it's in the reference implementation
			// https://github.com/Haivision/srt/blob/1d7b391905d7e344d80b86b39ac5c90fda8764a9/srtcore/core.cpp#L10610-L10614
			statistics: Timer::new(now, statistics_interval),
		}
	}

	pub(crate) fn next_timer(
		&self,
		now: Instant,
		has_packets_to_send: bool,
		next_message: Option<Instant>,
		unacked_packets: u32,
	) -> Instant {
		let timer = min(self.peer_idle.next_instant(), self.nak.next_instant());
		let timer = next_message.map_or(timer, |message| min(timer, message));
		let timer = if unacked_packets > 0 {
			min(self.full_ack.next_instant(), timer)
		} else {
			timer
		};
		let timer = if has_packets_to_send {
			min(self.snd.next_instant(), timer)
		} else {
			timer
		};

		max(now, timer)
	}

	pub(crate) fn check_snd(&mut self, now: Instant) -> Option<u32> {
		self.snd.check_expired(now)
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

	pub(crate) fn check_statistics(&mut self, now: Instant) -> Option<u32> {
		self.statistics.check_expired(now)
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
mod tests {
	use proptest::prelude::*;

	use super::*;

	use crate::packet::TimeSpan;

	proptest! {
		#[test]
		fn nak(simulated_rtt in 0i32..500_000) {
			prop_assume!(simulated_rtt >= 0);
			let mut rtt = Rtt::default();
			for _ in 0..1000 {
				rtt.update(TimeSpan::from_micros(simulated_rtt));
			}

			let ms = Duration::from_millis;
			let rtt_mean = rtt.mean_as_duration();
			let rtt_variance = rtt.variance_as_duration();

			// above lower bound of NAK
			prop_assume!((rtt_mean + 4 * rtt_variance) / 2 > ms(20));

			let start = Instant::ZERO;
			let mut timers = Timers::new(start, ms(10_000), ms(5_000));

			timers.update_rtt(&rtt);

			// NAKInterval = min(RTT + 4 * RTTVar / 2, 20ms) - i.e. floor 20ms
			assert_eq!(timers.nak.next_instant() - start, (rtt_mean + 4 * rtt_variance) / 2);

			// ACK is always 10ms
			assert_eq!(timers.full_ack.next_instant() - start, ms(10));
		}



		#[test]
		fn nak_lower_bound(simulated_rtt in 0i32..100_000) {
			prop_assume!(simulated_rtt >= 10_000);
			let mut rtt = Rtt::default();
			for _ in 0..1000 {
				rtt.update(TimeSpan::from_micros(simulated_rtt));
			}

			let ms = Duration::from_millis;
			let rtt_mean = rtt.mean_as_duration();
			let rtt_variance = rtt.variance_as_duration();

			// below lower bound of NAK
			prop_assume!((rtt_mean + 4 * rtt_variance) / 2 <= ms(20));

			let start = Instant::ZERO;
			let mut timers = Timers::new(start, ms(10_000), ms(5_000));

			timers.update_rtt(&rtt);

			// NAKInterval = min(RTT + 4 * RTTVar / 2, 20ms) - i.e. floor 20ms
			assert_eq!(timers.nak.next_instant() - start, ms(20));

			// ACK is always 10ms
			assert_eq!(timers.full_ack.next_instant() - start, ms(10));
		}


	}

	#[test]
	fn next_timer() {
		let ms = TimeSpan::from_millis;
		let start = Instant::ZERO;
		let mut timers = Timers::new(start, Duration::MAX, Duration::from_millis(5_000));

		// next timer should be ack, 10ms
		let now = start;
		let actual_timer = timers.next_timer(now, false, None, 1);
		assert_eq!(TimeSpan::from_interval(now, actual_timer), ms(10));

		// ack should be disabled if there are no packets waiting acknowledgement
		let actual_timer = timers.next_timer(now, false, None, 0);
		assert!(TimeSpan::from_interval(now, actual_timer) > ms(10));

		// fast forward the clock, ACK will fire before other timers
		let now = start + ms(15);
		// only ACK timer should fire
		assert!(timers.check_full_ack(now).is_some());
		assert!(timers.check_nak(now).is_none());
		assert!(!timers.peer_idle_expired(now));

		// NAK will have a lower bound period of 20ms
		let nak = ms(20);
		let actual_timer = timers.next_timer(now, false, Some(start + ms(10_000)), 1);
		assert_eq!(TimeSpan::from_interval(start, actual_timer), nak);

		// the NAK timer should trigger
		assert!(timers.check_full_ack(actual_timer).is_some());
		assert!(timers.check_nak(actual_timer).is_some());
		assert!(!timers.peer_idle_expired(actual_timer));

		timers.peer_received(actual_timer);
		assert!(!timers.peer_idle_expired(start + ms(5000)));
		assert!(timers.peer_idle_expired(actual_timer + ms(5000)));
	}
}
