use proptest::prelude::*;

use super::*;

use crate::{packet::TimeSpan, support::BURST};

impl Rtt {
	fn update(&mut self, sample: TimeSpan) {
		*self = api::smooth(*self, sample.as_micros().try_into().unwrap());
	}

	fn variance_as_duration(&self) -> Duration {
		Duration::from_micros(self.variance.into())
	}
}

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
		let mut timers = Timers::new(start, ms(5_000), Rtt::default(), Duration::from_micros(10));

		timers.update_rtt(rtt);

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
		let mut timers = Timers::new(start, ms(5_000), Rtt::default(), Duration::from_micros(10));

		timers.update_rtt(rtt);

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
		Rtt::default(),
		Duration::from_micros(10),
	);

	// ACK every SYN, NAK no more often than 20ms.
	assert_eq!(timers.full_ack.next_instant(), start + ms(10));
	assert_eq!(timers.nak.next_instant(), start + ms(20));

	let now = start + ms(15);
	assert!(timers.full_ack.check_expired(now).is_some());
	assert!(timers.nak.check_expired(now).is_none());
	assert!(timers.peer_idle.next_instant() > now);

	let nak = timers.nak.next_instant();
	assert!(timers.nak.check_expired(nak).is_some());

	timers.peer_idle.reset(nak.nanos());
	assert!(timers.peer_idle.next_instant() > start + ms(5000));
	assert!(timers.peer_idle.next_instant() <= nak + ms(5000));
}

/// The handshake's RTT sets the first NAK period.
#[test]
fn the_handshake_rtt_sets_the_nak_period() {
	let rtt = Rtt::initial(Duration::from_millis(100));
	// A handshake slowed by retries or access control seeds no longer an estimate.
	assert_eq!(Rtt::initial(Duration::from_secs(2)), rtt);
	let timers = Timers::new(Instant::ZERO, Duration::from_secs(5), rtt, Duration::from_micros(10));
	// (100 + 4 * 50) / 2
	assert_eq!(
		timers.nak.next_instant(),
		Instant::from_elapsed(Duration::from_millis(150))
	);
}

#[test]
fn idle_credit_is_bounded_and_spent_once() {
	let period = Duration::from_micros(10);
	let mut timers = Timers::new(Instant::ZERO, Duration::from_secs(5), Rtt::default(), period);
	for now in [Instant::ZERO, Instant::from_elapsed(Duration::from_secs(1))] {
		for _ in 0..BURST {
			timers.snd.advance(now.nanos(), 0);
			assert!(timers.snd.can_send());
			timers.snd.sent();
		}
		timers.snd.advance(now.nanos(), 0);
		assert!(!timers.snd.can_send());
		let next = now.saturating_add(period);
		assert_eq!(timers.snd.wake(now.nanos(), 1), next.nanos());
		timers.snd.advance(next.nanos(), 0);
		timers.snd.sent();
		assert!(!timers.snd.can_send());
	}
}

impl TimeBase {
	fn instant_from(&self, timestamp: TimeStamp) -> Instant {
		Instant::from_nanos(api::due(*self, timestamp.as_micros(), 0))
	}

	fn adjust(&mut self, now: Instant, drift: TimeSpan) {
		*self = api::adjust(*self, now.nanos(), drift.as_micros());
	}
}

proptest! {
	#[test]
	fn timestamp_roundtrip(expected_ts: u32) {
		let timebase = TimeBase::new(Instant::from_elapsed(Duration::from_micros(expected_ts as u64)));
		let expected_ts = TimeStamp::from_micros(expected_ts);

		let ts = timebase.timestamp_from(timebase.instant_from(expected_ts));

		prop_assert_eq!(ts, expected_ts);
	}

	#[test]
	fn timestamp_from(expected_offset: i32, n in -2..2) {
		let expected_offset = TimeSpan::from_micros(expected_offset / 2);
		let now = Instant::from_elapsed(Duration::from_micros(u32::MAX as u64) * 3);
		let timebase = TimeBase::new(now);
		// adjust the test instant time enough so that
		// 1) underflow and overflow are avoided
		// 2) TimeStamp rollover is covered
		let adjustment = ((u32::MAX as u64 + 1) as i64) * (n as i64);
		let instant = if adjustment > 0 {
			now.saturating_add(Duration::from_micros(adjustment as u64)) + expected_offset
		} else {
			now.saturating_sub(Duration::from_micros(-adjustment as u64)) + expected_offset
		};

		let ts = timebase.timestamp_from(instant);

		prop_assert_eq!(ts, TimeStamp::MIN + expected_offset);
	}

	#[test]
	fn adjust(drift: i16, clock_delta: i16) {
		// Both signed i16 offsets must fit before and after the start.
		let start = Instant::from_elapsed(Duration::from_micros(1 << 16));
		let drift = TimeSpan::from_micros(drift as i32);
		let clock_delta = TimeSpan::from_micros(clock_delta as i32);
		let mut timebase = TimeBase::new(start);
		let original_ts = timebase.timestamp_from(start);
		let now = start + clock_delta;

		timebase.adjust(now, drift);

		let original_time = timebase.instant_from(original_ts);
		assert_eq!(start + drift, original_time);

		let ts = timebase.timestamp_from(start);
		prop_assert_eq!(ts, original_ts - drift);
	}
}

#[test]
fn timestamp_from_past() {
	let now = Instant::from_elapsed(Duration::from_micros(u32::MAX as u64));
	let timebase = TimeBase::new(now);

	let ts = timebase.timestamp_from(now + TimeSpan::MIN);

	assert_eq!(ts, TimeStamp::MIN + TimeSpan::MIN);
}

#[test]
fn timestamp_from_future() {
	let now = Instant::ZERO;
	let timebase = TimeBase::new(now);

	let ts = timebase.timestamp_from(now + TimeSpan::MAX);

	assert_eq!(ts, TimeStamp::MIN + TimeSpan::MAX);
}

/// Adjusting without drift between microseconds leaves the mapping where it was.
#[test]
fn adjusting_keeps_the_sub_microsecond_phase() {
	let start = Instant::from_elapsed(Duration::from_nanos(300));
	let mut base = TimeBase::new(start);
	let later = start.saturating_add(Duration::from_secs(10));
	let expected = base.timestamp_from(later);
	let mut now = start;
	for _ in 0..1000 {
		now = now.saturating_add(Duration::from_nanos(1_500));
		base.adjust(now, TimeSpan::ZERO);
	}
	assert_eq!(base.timestamp_from(later), expected);
}

/// A timer far behind `now` reports its elapsed periods, saturating rather than truncating,
/// and lands on the boundary just before `now` instead of keeping the remainder as credit.
#[test]
fn elapsed_periods_saturate_without_credit() {
	let ms = Duration::from_millis;
	let mut timer = Timer::new(0, ms(1).as_nanos());
	assert_eq!(timer.check_expired(Instant::ZERO), None);
	let now = Instant::from_elapsed(ms(10) + Duration::from_micros(500));
	assert_eq!(timer.check_expired(now), Some(10));
	assert_eq!(timer.next_instant(), Instant::from_elapsed(ms(11)));
	assert_eq!(timer.check_expired(now), None);

	// 2^32 periods and then some: a truncating count would report a handful.
	let mut timer = Timer::new(0, ms(1).as_nanos());
	timer.set_period(0);
	let far = Instant::from_elapsed(Duration::from_micros((1 << 32) + 5));
	assert_eq!(timer.check_expired(far), Some(u32::MAX));
	assert_eq!(timer.next_instant(), far.saturating_add(Duration::from_micros(1)));
}

/// A timer polled exactly at its deadline fires there.
#[test]
fn fires_at_its_deadline() {
	let mut timer = Timer::new(0, Duration::from_secs(1).as_nanos());
	let deadline = timer.next_instant();
	assert_eq!(timer.check_expired(deadline), Some(1));
	assert!(timer.next_instant() > deadline);
}
