//! The peer's clock follows its drift, and neither jitter nor steps in the delay.

use std::time::Duration;

use proptest::prelude::*;
use rand::{RngExt, SeedableRng, rngs::StdRng};

use crate::{
	Instant, api,
	packet::{TimeSpan, TimeStamp},
	protocol::time::TimeBase,
};

/// The samples in one average, as in libsrt.
const WINDOW: i32 = 1_000;

/// The peer's clock as [`api::Store`] keeps it.
struct SynchronizedRemoteClock(api::Peer);

impl SynchronizedRemoteClock {
	fn new(base: TimeBase) -> Self {
		Self(api::peer(base))
	}

	/// How far a sample moves the clock, if it does.
	fn sample(&mut self, now: Instant, ts: TimeStamp) -> Option<TimeSpan> {
		let moved = api::sample(&mut self.0, now.nanos(), ts.as_micros());
		(moved != 0).then_some(TimeSpan::from_micros(moved))
	}

	fn monotonic_instant_from(&mut self, ts: TimeStamp) -> Instant {
		Instant::from_nanos(api::release(&mut self.0, ts.as_micros()))
	}

	fn instant_from(&self, ts: TimeStamp) -> Instant {
		Instant::from_nanos(api::due(self.0.base, ts.as_micros(), 0))
	}
}

#[test]
fn a_peer_older_than_the_driver() {
	let start = Instant::ZERO;
	let peer_ts = TimeStamp::from_micros(100_000);
	let clock = SynchronizedRemoteClock::new(TimeBase::at(start, peer_ts));
	assert_eq!(clock.instant_from(peer_ts), start);
}

/// Bursts of queueing that recur in every window neither stop the clock following drift nor pull
/// it off the average delay.
#[test]
fn recurring_bursts_do_not_hide_drift() {
	const INTERVAL: i64 = 10_000;
	const BURST: i64 = 100_000;
	for ppm in [-100, 100] {
		let start = Instant::ZERO + TimeSpan::MAX;
		let mut clock = SynchronizedRemoteClock::new(TimeBase::new(start));
		// The average delay, give or take what drifts in three windows.
		let margin = 3 * i64::from(WINDOW) * INTERVAL * 100 / 1_000_000 + 2;
		let bounds = BURST / 10 - margin..=BURST / 10 + margin;

		for sample in 0..360_000 {
			let sent = sample * INTERVAL;
			let ts = TimeStamp::from_micros(sent as u32);
			let undelayed = start.saturating_add(Duration::from_micros((sent + sent * ppm / 1_000_000) as u64));
			let delay = if (300..400).contains(&(sample % 1_000)) {
				BURST
			} else {
				0
			};
			clock.sample(undelayed.saturating_add(Duration::from_micros(delay as u64)), ts);

			let error = i64::from(TimeSpan::from_interval(undelayed, clock.instant_from(ts)).as_micros());
			if sample >= 3 * i64::from(WINDOW) {
				assert!(
					bounds.contains(&error),
					"{error} us off after {sample} samples, outside {bounds:?}"
				);
			}
		}
	}
}

/// A step already followed does not vouch for the next one.
#[test]
fn a_second_step_in_delay_is_not_drift() {
	let start = Instant::ZERO + TimeSpan::MAX;
	let mut clock = SynchronizedRemoteClock::new(TimeBase::new(start));
	let first = TimeSpan::from_millis(50);
	for sample in 1..=3 * WINDOW {
		let elapsed = TimeSpan::from_micros(sample * 10_000);
		let ts = TimeStamp::MIN + elapsed;
		let step = if sample <= 2 * WINDOW { first } else { first * 2 };
		clock.sample(start + elapsed + step, ts);
		let expected = if sample < 2 * WINDOW { TimeSpan::ZERO } else { first };
		assert_eq!(clock.instant_from(ts), start + elapsed + expected, "sample {sample}");
	}
}

/// How a path delays packets beyond its shortest delay, in microseconds up to a limit.
#[derive(Clone, Copy, Debug)]
enum Jitter {
	/// Each packet on its own.
	Uniform,
	/// A random walk, alike from one packet to the next for this many samples or so.
	Correlated(f64),
	/// A queue that is mostly empty, filling in bursts and then draining.
	Queue,
}

struct Path {
	jitter: Jitter,
	limit: f64,
	rng: StdRng,
	delay: f64,
}

impl Path {
	fn new(jitter: Jitter, limit: u32, seed: u64) -> Self {
		let mut rng = StdRng::seed_from_u64(seed);
		let limit = f64::from(limit);
		let delay = rng.random_range(0.0..=1.0) * limit;
		Self {
			jitter,
			limit,
			rng,
			delay,
		}
	}

	fn next(&mut self) -> i64 {
		let limit = self.limit;
		self.delay = match self.jitter {
			Jitter::Uniform => self.rng.random_range(0.0..=1.0) * limit,
			Jitter::Correlated(samples) => {
				let step = limit / samples.sqrt();
				self.delay + self.rng.random_range(-1.0..=1.0) * step
			}
			Jitter::Queue if self.rng.random_bool(0.01) => self.delay + self.rng.random_range(0.0..=1.0) * limit,
			Jitter::Queue => self.delay - limit / 50.0,
		}
		.clamp(0.0, limit);
		self.delay as i64
	}
}

fn jitter() -> impl Strategy<Value = Jitter> {
	prop_oneof![
		Just(Jitter::Uniform),
		(1.0..2_000.0).prop_map(Jitter::Correlated),
		Just(Jitter::Queue),
	]
}

proptest! {
	#![proptest_config(ProptestConfig::with_cases(32))]

	/// The clock stays within the jitter's own range of a drifting peer, plus the drift of three
	/// windows, over two hours: long enough for the peer's 32-bit timestamps to wrap.
	#[test]
	fn drift_is_followed_through_jitter(
		// Crystals are specified within 100 ppm or so; allow for far worse.
		ppm in -500_i64..=500,
		interval in 20_000_i64..=100_000,
		jitter in jitter(),
		limit in 0_u32..=200_000,
		start_ts: u32,
		seed: u64,
	) {
		let mut path = Path::new(jitter, limit, seed);
		let start = Instant::ZERO + TimeSpan::MAX;
		let mut clock = SynchronizedRemoteClock::new(TimeBase::at(
			start.saturating_add(Duration::from_micros(path.next() as u64)),
			TimeStamp::from_micros(start_ts),
		));
		let margin = 3 * i64::from(WINDOW) * interval * ppm.abs() / 1_000_000 + 2;
		let bounds = -margin..=i64::from(limit) + margin;

		for sample in 0..2 * 3_600_000_000 / interval {
			let sent = sample * interval;
			let ts = TimeStamp::from_micros(start_ts.wrapping_add(sent as u32));
			let undelayed = start.saturating_add(Duration::from_micros((sent + sent * ppm / 1_000_000) as u64));
			clock.sample(undelayed.saturating_add(Duration::from_micros(path.next() as u64)), ts);

			let error = i64::from(TimeSpan::from_interval(undelayed, clock.instant_from(ts)).as_micros());
			prop_assert!(bounds.contains(&error), "{error} us off after {sample} samples, outside {bounds:?}");
		}
	}

	/// A step in delay moves the clock no further than the jitter does for a whole window. One
	/// that lasts is followed within three.
	#[test]
	fn a_step_in_delay_is_not_drift(
		step in prop_oneof![-500_000_i32..=-50_000, 50_000..=500_000],
		at in 1..=WINDOW,
		limit in 0_u32..=20_000,
		seed: u64,
	) {
		let mut path = Path::new(Jitter::Uniform, limit, seed);
		let start = Instant::ZERO + TimeSpan::MAX;
		let mut clock = SynchronizedRemoteClock::new(TimeBase::new(start + TimeSpan::from_micros(path.next() as i32)));
		let limit = limit as i32;

		for sample in 0..at + 3 * WINDOW {
			let elapsed = TimeSpan::from_micros(sample * 10_000);
			let ts = TimeStamp::MIN + elapsed;
			let step = TimeSpan::from_micros(if sample < at { 0 } else { step });
			clock.sample(start + elapsed + step + TimeSpan::from_micros(path.next() as i32), ts);

			let moved = TimeSpan::from_interval(start + elapsed, clock.instant_from(ts)).as_micros();
			if sample < at + WINDOW - 1 {
				prop_assert!((-1..=limit + 1).contains(&moved), "moved {moved} us by sample {sample}");
			}
		}
		let moved = TimeSpan::from_interval(start, clock.instant_from(TimeStamp::MIN)).as_micros();
		prop_assert!((step - 1..=step + limit + 1).contains(&moved), "ended {moved} us off");
	}
}

proptest! {
	/// A constant offset, however large, is corrected whole once a second window agrees, and only then.
	#[test]
	fn an_offset_is_corrected_once(offset: i32) {
		let offset = TimeSpan::from_micros(offset / 2);
		let start = Instant::ZERO + TimeSpan::MAX;
		let start_ts = TimeStamp::from_micros(100_000_000);
		let mut clock = SynchronizedRemoteClock::new(TimeBase::at(start, start_ts));

		for sample in 1..=4 * WINDOW {
			let elapsed = TimeSpan::from_micros(sample);
			let ts = start_ts + elapsed;
			let now = start + elapsed + offset;
			let corrected = sample == 2 * WINDOW && offset != TimeSpan::ZERO;
			prop_assert_eq!(clock.sample(now, ts), corrected.then_some(offset));
			let expected = if sample < 2 * WINDOW { start + elapsed } else { now };
			prop_assert_eq!(clock.instant_from(ts), expected, "sample {}", sample);
		}
	}

	#[test]
	fn monotonic_instant(offset: i32) {
		let offset = TimeSpan::from_micros(offset / 2);
		let start = Instant::ZERO + TimeSpan::MAX;
		let start_ts = TimeStamp::from_micros(100_000_000);
		let mut clock = SynchronizedRemoteClock::new(TimeBase::at(start, start_ts));

		let mut last = clock.monotonic_instant_from(start_ts);
		for sample in 1..=2 * WINDOW + 1 {
			let elapsed = TimeSpan::from_micros(sample);
			let ts = start_ts + elapsed;
			clock.sample(start + elapsed + offset, ts);

			let instant = clock.monotonic_instant_from(ts);
			prop_assert!(instant >= last);
			last = instant;
		}
	}
}
