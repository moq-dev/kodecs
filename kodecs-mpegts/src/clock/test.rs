use super::{Liveness, Pcr, ProgramClock, Span};
use crate::mux_rate::PCR_WRAP;
use crate::packet::{PACKET_SIZE, Pid};
use std::time::{Duration, Instant};

const MS: u64 = 27_000;
/// Packets between two PCRs.
const APART: u64 = 100;

/// A clock fed a PCR every [`APART`] packets.
struct Feed {
	clock: ProgramClock,
	count: u64,
	start: Instant,
}

impl Feed {
	fn new() -> Self {
		Self {
			clock: ProgramClock::default(),
			count: 0,
			start: Instant::now(),
		}
	}

	/// The input offset of the packet `count`.
	fn offset(&self) -> u64 {
		self.count * PACKET_SIZE as u64
	}

	fn pcr(&mut self, raw: u64) {
		self.clock
			.pcr(Pcr::new(raw % PCR_WRAP, self.offset(), self.count, self.start));
		self.count += APART;
	}

	/// `n` PCRs 40 ms apart from `raw`. Returns the one to come next.
	fn run(&mut self, raw: u64, n: u64) -> u64 {
		for i in 0..n {
			self.pcr(raw + i * 40 * MS);
		}
		raw + n * 40 * MS
	}

	/// A PES in the packet after the last PCR.
	fn span(&self) -> Span {
		let offset = self.offset() - (APART - 1) * PACKET_SIZE as u64;
		self.clock.span(offset).unwrap()
	}

	fn elapsed(&self) -> u64 {
		self.clock.elapsed() / MS
	}
}

/// The reading takes valid steps alone at their word, through the wrap, and the packets of the
/// rest at the pace measured.
#[test]
fn a_clock_runs_through_the_wrap_and_a_corrupt_pcr() {
	let mut feed = Feed::new();
	let next = feed.run(PCR_WRAP - 100 * MS, 30);
	assert_eq!(feed.elapsed(), 1_160);
	// A PCR hours ahead, then the clock carrying on where it was.
	feed.pcr(next + 23_861_000 * MS);
	feed.pcr(next);
	assert_eq!(feed.elapsed(), 1_240);
	feed.pcr(next + 40 * MS);
	assert_eq!(feed.elapsed(), 1_280);
}

/// A flagged break ends the pace too, once the interval across it is charged.
#[test]
fn a_clock_measures_a_pace_of_its_own_past_a_break() {
	let mut feed = Feed::new();
	feed.run(0, 30);
	feed.clock.discontinuity();
	feed.pcr(77);
	assert_eq!(feed.elapsed(), 1_200);
	assert_eq!(
		feed.clock.at(feed.count + 1_000_000),
		feed.clock.elapsed(),
		"no pace yet"
	);
}

/// An interval a loss emptied says nothing of how long the packets after it take.
#[test]
fn a_loss_does_not_run_a_clock_ahead() {
	let mut feed = Feed::new();
	feed.pcr(0);
	feed.count = 1;
	feed.run(40 * MS, 50);
	assert_eq!(feed.elapsed(), 2_000);
}

/// An open interval is charged once it outlasts any valid one, and stays charged when a small
/// step closes it. The same value sent again leaves it open.
#[test]
fn a_silent_or_frozen_clock_runs_on_the_packets() {
	for frozen in [false, true] {
		let mut feed = Feed::new();
		let next = feed.run(0, 30);
		let before = feed.clock.elapsed();
		assert_eq!(
			feed.clock.at(feed.count + APART),
			before,
			"still within a valid interval"
		);
		for _ in 0..100 {
			match frozen {
				true => feed.pcr(next - 40 * MS),
				false => feed.count += APART,
			}
			assert_eq!(feed.clock.elapsed(), before);
		}
		// 101 intervals of 40 ms, less the second a PCR may yet close.
		let open = feed.clock.at(feed.count);
		assert_eq!((open - before) / MS, 101 * 40 - 1_000);
		feed.pcr(next);
		assert_eq!(feed.clock.elapsed(), open);
	}
	// A clock written in coarser steps than its PCRs come runs no faster for it.
	let mut feed = Feed::new();
	for i in 0..50 {
		feed.pcr(i / 2 * 80 * MS);
	}
	assert_eq!(feed.elapsed(), 24 * 80);
}

/// A program that takes its clock from another PID reads on there: on one of its own past the
/// break, and on one already running without going back or counting twice.
#[test]
fn a_moved_clock_never_runs_back() {
	let mut from = Feed::new();
	let next = from.run(0, 30);
	let mut to = Feed {
		clock: from.clock.moved(Pid(7)),
		..from
	};
	assert_eq!(to.clock.generation() >> 48, 7);
	assert!(
		to.clock.span(to.offset()).is_none(),
		"nothing timed on its own PCRs yet"
	);
	let next = to.run(next, 30);
	assert_eq!(to.elapsed(), 2_360);

	let mut slow = Feed::new();
	slow.run(0, 3);
	slow.clock.catch_up(&to.clock, to.count - APART + 5);
	assert_eq!(slow.elapsed(), 2_360);
	slow.count = to.count;
	slow.pcr(next);
	assert_eq!(slow.elapsed(), 2_400, "only the packets since the other's last");
	slow.pcr(next + 40 * MS);
	assert_eq!(slow.elapsed(), 2_440);

	// One that kept running takes what was brought as part of the interval open.
	let (mut ahead, mut behind) = (Feed::new(), Feed::new());
	ahead.run(0, 6);
	let next = behind.run(0, 3);
	behind.clock.catch_up(&ahead.clock, behind.count);
	assert_eq!(behind.elapsed(), 200);
	behind.run(next, 2);
	assert_eq!(behind.elapsed(), 240);
}

/// A byte is placed between the PCRs either side of it, across the wrap too.
#[test]
fn a_span_is_placed_between_its_pcrs() {
	let mut feed = Feed::new();
	feed.pcr(PCR_WRAP - 1_000);
	let mut span = feed.span();
	span.place(&feed.clock);
	assert_eq!(span.ticks(), None);
	feed.pcr(1_000);
	span.place(&feed.clock);
	// The header's ten bytes before the PCR's put it that much earlier.
	let ticks = PCR_WRAP - 1_000 + 2_000 * (PACKET_SIZE as u64 - 10) / (APART * PACKET_SIZE as u64);
	assert_eq!(span.ticks(), Some(ticks));
}

/// One no PCR follows takes the pace of the last two, and only on the timebase it started in,
/// however that ended.
#[test]
fn a_span_is_settled_where_its_timebase_ends() {
	type End = fn(&mut Feed);
	let ends: [End; 4] = [
		|feed| feed.clock.discontinuity(),
		// Back, and ahead by more than elapsed time can be.
		|feed| feed.pcr(1),
		|feed| feed.pcr(20_000 * MS),
		|_| {},
	];
	for end in ends {
		let mut feed = Feed::new();
		feed.run(100 * MS, 2);
		let mut span = feed.span();
		end(&mut feed);
		match span.generation() == feed.clock.generation() {
			true => span.settle(&feed.clock),
			false => span.place(&feed.clock),
		}
		let ticks = 140 * MS + 40 * MS * (PACKET_SIZE as u64 - 10) / (APART * PACKET_SIZE as u64);
		assert_eq!(span.ticks(), Some(ticks));
	}
	// A lone PCR says nothing of how fast it runs.
	let mut feed = Feed::new();
	feed.pcr(0);
	let mut span = feed.span();
	feed.clock.discontinuity();
	span.place(&feed.clock);
	assert_eq!(span.ticks(), None);
	// Nor does another PID's clock.
	let other = ProgramClock::new(Pid(9), 0, crate::mux_rate::Verdict::Unmeasured);
	span.settle(&other);
	assert_eq!(span.ticks(), None);
}

#[test]
fn a_stream_is_quiet_from_when_it_last_delivered() {
	let mut liveness = Liveness::default();
	let on = Pid(0x100);
	liveness.register(on, Some(0));
	assert_eq!(
		liveness.stream(on, Some(360 * MS)),
		(0, Some(Duration::from_millis(360)))
	);
	liveness.delivered(on, 3, Some(400 * MS));
	assert_eq!(
		liveness.stream(on, Some(440 * MS)),
		(3, Some(Duration::from_millis(40)))
	);
	liveness.retire(on);
	assert_eq!(liveness.stream(on, Some(440 * MS)), (3, None));
	liveness.register(on, Some(500 * MS));
	assert_eq!(liveness.stream(on, Some(500 * MS)), (3, Some(Duration::ZERO)));
}

/// A PTS read before the broadcast clock's zero leaves the unwrap history as it was, so the
/// next PTS still follows the last good one.
#[test]
fn a_pts_before_zero_leaves_the_unwrap_history() {
	const WRAP: u64 = 1 << 33;
	let mut pts = super::PtsUnwrap::default();
	assert_eq!(pts.pts(90_000), Some(90_000));
	assert_eq!(pts.pts(WRAP - 90_000), None, "a straggler behind the wrap");
	assert_eq!(pts.pts(180_000), Some(180_000));
	// A genuine wrap still carries into the next one.
	assert_eq!(pts.pts(WRAP / 2 + 180_000), Some(WRAP / 2 + 180_000));
	assert_eq!(pts.pts(1_000), Some(WRAP + 1_000));
}

/// Seeded differential oracle for `Liveness` across 32 PIDs, retirement, re-registration, zero
/// deliveries, and missing clocks.
#[test]
fn liveness_matches_reference_oracle_across_rehash() {
	use std::collections::HashMap;
	#[derive(Default)]
	struct OracleEntry {
		units: u64,
		last: Option<u64>,
		retired: bool,
	}
	let mut state = 0x51a7_c0de_1234_5678u64;
	let mut next = || {
		state ^= state << 13;
		state ^= state >> 7;
		state ^= state << 17;
		state
	};
	let mut liveness = Liveness::default();
	let mut oracle: HashMap<Pid, OracleEntry> = HashMap::new();
	let steps = if cfg!(miri) { 80 } else { 400 };
	let mut clock = 0u64;
	for _ in 0..steps {
		// 32 distinct PIDs force initial alloc (16) and rehash (32 -> 64).
		let pid = Pid((next() % 32) as u16 + 0x100);
		clock = clock.saturating_add((next() % 50) * MS);
		let now = if next() % 7 == 0 { None } else { Some(clock) };
		match next() % 4 {
			0 => {
				liveness.register(pid, now);
				let e = oracle.entry(pid).or_insert(OracleEntry {
					units: 0,
					last: now,
					retired: false,
				});
				if e.retired {
					e.last = now;
				}
				e.retired = false;
			}
			1 => {
				liveness.retire(pid);
				if let Some(e) = oracle.get_mut(&pid) {
					e.retired = true;
				}
			}
			2 => {
				let units = next() % 4;
				liveness.delivered(pid, units, now);
				if units > 0
					&& let Some(e) = oracle.get_mut(&pid)
				{
					e.units = e.units.saturating_add(units);
					e.last = now;
				}
			}
			_ => {
				let got = liveness.stream(pid, now);
				let expected = oracle.get(&pid).map_or((0, None), |e| {
					let quiet = if e.retired {
						None
					} else {
						now.and_then(|n| e.last.map(|l| n.saturating_sub(l)))
							.map(|ticks| Duration::from_nanos((u128::from(ticks) * 1000 / 27) as u64))
					};
					(e.units, quiet)
				});
				assert_eq!(got, expected, "pid={pid} now={now:?}");
			}
		}
	}
}
