use proptest::prelude::*;

use super::*;

use crate::packet::TimeSpan;

proptest! {
	#[test]
	fn nak(simulated_rtt in 0i32..500_000) {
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
		let mut timers = Timers::new(start, ms(5_000), &Rtt::default(), Duration::from_micros(10));

		timers.update_rtt(&rtt);

		// NAKInterval = min(RTT + 4 * RTTVar / 2, 20ms) - i.e. floor 20ms
		assert_eq!(timers.nak.next_instant() - start, (rtt_mean + 4 * rtt_variance) / 2);

		// ACK is always 10ms
		assert_eq!(timers.full_ack.next_instant() - start, ms(10));
	}

	#[test]
	fn nak_lower_bound(simulated_rtt in 10_000i32..100_000) {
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
		let mut timers = Timers::new(start, ms(5_000), &Rtt::default(), Duration::from_micros(10));

		timers.update_rtt(&rtt);

		// NAKInterval = min(RTT + 4 * RTTVar / 2, 20ms) - i.e. floor 20ms
		assert_eq!(timers.nak.next_instant() - start, ms(20));

		// ACK is always 10ms
		assert_eq!(timers.full_ack.next_instant() - start, ms(10));
	}
}

#[test]
fn timers() {
	let ms = TimeSpan::from_millis;
	let start = Instant::ZERO;
	let mut timers = Timers::new(
		start,
		Duration::from_millis(5_000),
		&Rtt::default(),
		Duration::from_micros(10),
	);

	// ACK every SYN, NAK no more often than 20ms.
	assert_eq!(timers.next_full_ack(), start + ms(10));
	assert_eq!(timers.next_nak(), start + ms(20));

	let now = start + ms(15);
	assert!(timers.check_full_ack(now).is_some());
	assert!(timers.check_nak(now).is_none());
	assert!(!timers.peer_idle_expired(now));

	let nak = timers.next_nak();
	assert!(timers.check_nak(nak).is_some());

	timers.peer_received(nak);
	assert!(!timers.peer_idle_expired(start + ms(5000)));
	assert!(timers.peer_idle_expired(nak + ms(5000)));
}

/// The handshake's RTT sets the first NAK period.
#[test]
fn the_handshake_rtt_sets_the_nak_period() {
	let rtt = Rtt::initial(Duration::from_millis(100));
	// A handshake slowed by retries or access control seeds no longer an estimate.
	assert_eq!(Rtt::initial(Duration::from_secs(2)), rtt);
	let timers = Timers::new(Instant::ZERO, Duration::from_secs(5), &rtt, Duration::from_micros(10));
	// (100 + 4 * 50) / 2
	assert_eq!(timers.next_nak(), Instant::from_elapsed(Duration::from_millis(150)));
}

#[test]
fn idle_credit_is_bounded_and_spent_once() {
	let period = Duration::from_micros(10);
	let mut timers = Timers::new(Instant::ZERO, Duration::from_secs(5), &Rtt::default(), period);
	for now in [Instant::ZERO, Instant::from_elapsed(Duration::from_secs(1))] {
		for _ in 0..Timers::BURST {
			timers.advance_snd(now, 0);
			assert!(timers.can_send());
			timers.sent();
		}
		timers.advance_snd(now, 0);
		assert!(!timers.can_send());
		let next = now.saturating_add(period);
		assert_eq!(timers.next_snd(now, 1), next);
		timers.advance_snd(next, 0);
		timers.sent();
		assert!(!timers.can_send());
	}
}
