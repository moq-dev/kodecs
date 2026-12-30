use super::*;

/// Four samples make a window.
const SAMPLE: u64 = WINDOW / 4;

/// The rate that `packets` in `ticks` of the PCR have.
fn rate(packets: u64, ticks: u64) -> u64 {
	(u128::from(packets * PACKET_BITS) * u128::from(PCR_HZ) / u128::from(ticks)) as u64
}

/// A meter, and where the multiplex it reads has got to.
#[derive(Default)]
struct Source {
	meter: Meter,
	pcr: u64,
	count: u64,
}

impl Source {
	fn new(meter: Meter) -> Self {
		Self {
			meter,
			..Self::default()
		}
	}
}

impl std::ops::Deref for Source {
	type Target = Meter;

	fn deref(&self) -> &Meter {
		&self.meter
	}
}

impl std::ops::DerefMut for Source {
	fn deref_mut(&mut self) -> &mut Meter {
		&mut self.meter
	}
}

/// Feed `intervals` of (packets, ticks), returning the published rate after each
/// call that changed it.
fn feed(source: &mut Source, intervals: impl IntoIterator<Item = (u64, u64)>) -> Vec<Option<u64>> {
	let Source { meter, pcr, count } = source;
	let mut changes = Vec::new();
	if !meter.started() {
		*count += 1;
		assert!(!meter.pcr(*pcr, *count));
	}
	for (packets, ticks) in intervals {
		*count += packets;
		*pcr = (*pcr + ticks) % PCR_WRAP;
		if meter.pcr(*pcr, *count) {
			changes.push(meter.published());
		}
	}
	changes
}

/// 2.5 Mb/s: 44 packets per 714_701 ticks, like the kyrion fixture.
const CBR: (u64, u64) = (44, 714_701);
/// Intervals of that length that fill one window exactly, so each feed below
/// starts and ends on a window boundary.
const PER_WINDOW: usize = 4 * SAMPLE.div_ceil(CBR.1) as usize;

/// Those that measure a rate from wherever they start, with the rest of the sample there.
const PER_JOIN: usize = PER_WINDOW + PER_WINDOW / 4;

#[test]
fn cbr_publishes_once_per_window() {
	let mut meter = Source::default();
	let changes = feed(&mut meter, std::iter::repeat_n(CBR, PER_WINDOW * 3));
	assert_eq!(changes, vec![Some(2_499_999)], "published once, then held");
}

#[test]
fn a_short_window_recovers_after_one_good_window() {
	let exact = (25_000, SAMPLE);
	let expected = rate(exact.0 * 4, WINDOW);
	let mut meter = Source::default();
	let short = [(24_937, SAMPLE), exact, exact, exact];
	assert_eq!(feed(&mut meter, short), vec![Some(rate(99_937, WINDOW))]);
	assert_eq!(feed(&mut meter, [exact; 4]), vec![Some(expected)]);
	assert!(feed(&mut meter, [exact; 8]).is_empty());
	assert!(feed(&mut meter, short).is_empty(), "small downward drift holds");

	let mut reused = Source::new(Meter::measured(Some(rate(99_937, WINDOW))));
	assert_eq!(feed(&mut reused, [exact; 4]), vec![Some(expected)]);
}

#[test]
fn upward_rounding_of_one_packet_holds() {
	// Real windows overshoot two seconds; one packet need not be an integer rate.
	let ticks = SAMPLE + 75_000;
	let published = rate(100_000, ticks * 4);
	let mut meter = Source::new(Meter::measured(Some(published)));
	assert!(
		feed(
			&mut meter,
			[(25_000, ticks), (25_000, ticks), (25_000, ticks), (25_001, ticks)]
		)
		.is_empty()
	);
	assert_eq!(
		feed(&mut meter, [(25_001, ticks); 4]),
		vec![Some(rate(100_002, ticks * 4)), Some(rate(100_004, ticks * 4))],
		"two packets more than the last"
	);
}

#[test]
fn upward_noise_republishes_only_at_a_new_high() {
	let (low, high) = ((25_000, SAMPLE), (25_002, SAMPLE));
	let mut meter = Source::new(Meter::measured(Some(rate(100_000, WINDOW))));
	assert_eq!(feed(&mut meter, [high; 4]), vec![Some(rate(100_008, WINDOW))]);
	// Each upward step raises the bar, so jitter below the high mark never republishes.
	let jitter = [[low; 4], [high; 4], [low, high, low, high]].concat().repeat(4);
	assert!(feed(&mut meter, jitter).is_empty());
}

#[test]
fn vbr_never_publishes() {
	let mut meter = Source::default();
	assert_eq!(meter.verdict(), Verdict::Unmeasured);
	// A file-paced source: the clock is a grid but the packets come in bursts.
	let vbr =
		|windows: u64| (0..PER_WINDOW as u64 * windows).map(|i| (if (i / 7) % 2 == 0 { 10 } else { 60 }, 714_701));
	assert!(feed(&mut meter, vbr(1).skip(1)).is_empty());
	assert_eq!(meter.verdict(), Verdict::Unmeasured, "no window has completed");
	assert!(feed(&mut meter, vbr(2)).is_empty());
	assert_eq!((meter.verdict(), meter.published()), (Verdict::Variable, None));
	// A break keeps the verdict, as it keeps a rate.
	meter.discontinuity();
	assert_eq!(meter.verdict(), Verdict::Variable);

	// A meter restarted on what was recorded takes the verdict up.
	let mut reused = Source::new(Meter::judged(meter.verdict()));
	assert_eq!((reused.verdict(), reused.published()), (Verdict::Variable, None));
	assert!(feed(&mut reused, vbr(1)).is_empty());
	assert_eq!(
		feed(&mut reused, std::iter::repeat_n(CBR, PER_WINDOW)),
		vec![Some(2_499_999)]
	);
	assert_eq!(reused.verdict(), Verdict::Constant(2_499_999));

	// Zero is no rate that was measured.
	assert_eq!(Meter::measured(Some(0)).verdict(), Verdict::Unmeasured);
	assert_eq!(Meter::judged(Verdict::Constant(0)).verdict(), Verdict::Unmeasured);
}

#[test]
fn a_glitch_holds_the_rate_and_a_new_rate_replaces_it() {
	let mut meter = Source::default();
	assert_eq!(
		feed(&mut meter, std::iter::repeat_n(CBR, PER_WINDOW)),
		vec![Some(2_499_999)]
	);

	// One outlier interval throws its sample; the other samples still agree.
	let glitch = std::iter::once((200, 714_701)).chain(std::iter::repeat_n(CBR, PER_WINDOW - 1));
	assert!(feed(&mut meter, glitch).is_empty());
	assert_eq!(meter.published(), Some(2_499_999));

	// A downward half-percent fluctuation does not change the catalog.
	let noise = std::iter::repeat_n((44, 718_400), PER_WINDOW);
	assert!(feed(&mut meter, noise).is_empty());

	// A stable window at a clearly different rate replaces the published one.
	let faster = std::iter::repeat_n((88, 714_701), PER_JOIN);
	let changes = feed(&mut meter, faster);
	assert!(changes.iter().all(Option::is_some), "never unmeasured in between");
	assert_eq!(changes.last(), Some(&Some(4_999_998)));
}

#[test]
fn instability_clears_and_a_fresh_window_republishes() {
	let mut meter = Source::default();
	assert_eq!(
		feed(&mut meter, std::iter::repeat_n(CBR, PER_WINDOW)),
		vec![Some(2_499_999)]
	);

	// A full window with nothing at the published rate clears it once.
	let vbr = (0..PER_WINDOW as u64).map(|i| (if (i / 7) % 2 == 0 { 10 } else { 30 }, 714_701));
	assert_eq!(feed(&mut meter, vbr), vec![None]);
	assert_eq!(meter.verdict(), Verdict::Variable);

	// The stream settles again: published after one fresh stable window, not before.
	// Its half seconds are the clock's own, so it is one interval shorter.
	let changes = feed(&mut meter, std::iter::repeat_n(CBR, PER_WINDOW - 2));
	assert!(changes.is_empty(), "no publish before the window fills");
	assert_eq!(feed(&mut meter, [CBR]), vec![Some(2_499_999)]);
}

#[test]
fn a_clock_break_keeps_the_rate_until_a_window_judges_it() {
	let mut meter = Source::default();
	assert_eq!(
		feed(&mut meter, std::iter::repeat_n(CBR, PER_WINDOW)),
		vec![Some(2_499_999)]
	);
	meter.discontinuity();
	assert_eq!(meter.published(), Some(2_499_999), "a declared break keeps the rate");
	// The same multiplex after the break confirms it without republishing.
	assert!(feed(&mut meter, std::iter::repeat_n(CBR, PER_WINDOW * 2)).is_empty());

	// A backwards clock without the flag is a break too, and keeps the rate the same way.
	(meter.pcr, meter.count) = (1, meter.count + 1);
	let (pcr, count) = (meter.pcr, meter.count);
	assert!(!meter.meter.pcr(pcr, count), "the clock jumped backwards");
	assert_eq!(meter.published(), Some(2_499_999));
	// Its interval to the next PCR is measured: the window restarts from the break.
	assert!(feed(&mut meter, std::iter::repeat_n(CBR, PER_WINDOW)).is_empty());

	// A window after the break that no longer agrees clears it, as any window would.
	meter.discontinuity();
	let vbr = (0..PER_JOIN as u64).map(|i| (if (i / 7) % 2 == 0 { 10 } else { 30 }, 714_701));
	assert_eq!(feed(&mut meter, vbr), vec![None]);
}

#[test]
fn survives_the_pcr_wrap() {
	let mut meter = Source {
		pcr: PCR_WRAP - CBR.1 * 3,
		..Default::default()
	};
	let changes = feed(&mut meter, std::iter::repeat_n(CBR, PER_JOIN));
	assert_eq!(changes, vec![Some(2_499_999)]);
}

/// One PCR per IDR at 60 fps. All four half-second samples agree exactly,
/// even with recurring bursts at different rates or a small frame every sixth IDR.
#[test]
fn all_intra_vbr_does_not_lock_to_the_average() {
	for cadence in [
		[11, 11, 11, 11, 11, 14],
		[25, 25, 25, 25, 25, 28],
		[87, 89, 89, 90, 90, 95],
		[6, 12, 12, 12, 12, 12],
		[10, 11, 11, 12, 12, 13],
	] {
		let intervals = cadence
			.into_iter()
			.cycle()
			.take(120)
			.map(|packets| (packets, PCR_HZ / 60));
		let mut meter = Source::default();
		assert!(feed(&mut meter, intervals).is_empty(), "{cadence:?}");
		assert_eq!(meter.verdict(), Verdict::Variable, "{cadence:?}");
	}
}

/// 10 Mb/s with a PCR every 25 ms: one lost seven-packet datagram in a window is a dip its
/// other samples outvote, whether or not a rate is published yet.
#[test]
fn a_lost_datagram_keeps_a_constant_rate() {
	const PCR: (u64, u64) = (166, PCR_HZ / 40);
	let window = |lost: &[usize]| -> Vec<(u64, u64)> {
		(0..80)
			.map(|at| (PCR.0 - 7 * u64::from(lost.contains(&at)), PCR.1))
			.collect()
	};
	let mut meter = Source::default();
	assert_eq!(
		feed(&mut meter, window(&[30])),
		vec![Some(rate(166 * 80 - 7, WINDOW))],
		"published from the window that lost it"
	);
	assert_eq!(feed(&mut meter, window(&[])), vec![Some(rate(166 * 80, WINDOW))]);
	assert!(feed(&mut meter, window(&[30])).is_empty(), "held through one loss");
	assert!(
		feed(&mut meter, window(&[3, 30, 50])).is_empty(),
		"held while a sample is clean"
	);

	// One that turns variable at the same average still loses it, though it only dips.
	let vbr = [168, 168, 168, 168, 158].into_iter().cycle().take(80);
	let vbr = vbr.map(|packets| (packets, PCR.1));
	assert_eq!(feed(&mut meter, vbr), vec![None]);
	assert_eq!(meter.verdict(), Verdict::Variable);
}

/// The packets between consecutive PCRs of `scte35/kyrion_dirtystart.ts` in `moq-dev/moq`, a
/// hardware encoder's capture joined mid-stream, less 41, as letters: a capital one is
/// 690_336 ticks long, any other 676_800.
const KYRION: &str = "\
	CccDbcCcbCcBcbCbcCcbDbcDcBdbBcbDcbDcCcbDbcBcbDbCcbDbbCccDbaDbDbcCcbDbbDbDbcCcbEdcDddDcDe\
	cDccEccFbDccDdbEcdEbEccCddGbcEdcDgDbcDccCddDcDbdDdbCcbDbDecFadDdcDcdDcCcbDcbCccCbCdcDcc";

fn kyrion() -> Vec<(u64, u64)> {
	let interval = |step: u8| match step {
		b'A'..=b'Z' => (41 + u64::from(step - b'A'), 690_336),
		_ => (41 + u64::from(step - b'a'), 676_800),
	};
	KYRION.bytes().map(interval).collect()
}

/// The verdict after each of `intervals`, from a clock that starts at `pcr`.
fn verdicts(pcr: u64, intervals: &[(u64, u64)]) -> Vec<Verdict> {
	let mut source = Source {
		pcr,
		..Default::default()
	};
	let mut verdicts = Vec::new();
	for &interval in intervals {
		feed(&mut source, [interval]);
		verdicts.push(source.verdict());
	}
	verdicts
}

/// Wherever a receiver joins, and wherever the clock's half seconds fall in the stream.
#[test]
fn a_capture_is_constant_from_every_pcr() {
	let intervals = kyrion();
	let total: u64 = intervals.iter().map(|(_, ticks)| ticks).sum();
	for phase in (0..SAMPLE).step_by(675_000) {
		let mut before = 0;
		let mut rates = Vec::new();
		let mut starts = 0;
		for start in 0..intervals.len() {
			let from = phase + before;
			before += intervals[start].1;
			// Less may hold no window.
			if total - (from - phase) < SAMPLE + WINDOW + 690_336 {
				break;
			}
			let verdicts = verdicts(from, &intervals[start..]);
			assert!(!verdicts.contains(&Verdict::Variable), "{phase} {start}");
			rates.push(verdicts.last().unwrap().constant().expect("measured"));
			starts += 1;
		}
		assert!(starts > 70);
		// A drop of a hundredth is held.
		let (low, high) = (rates.iter().min().unwrap(), rates.iter().max().unwrap());
		assert!((high - low) * 100 <= *high, "{phase}: {low}..{high}");
	}
}

/// Wherever in a sample a constant rate gives way to another, the old one stands until then.
#[test]
fn a_new_rate_replaces_the_old_without_a_gap() {
	for (old, new) in [(100, 200), (200, 100), (100, 104), (104, 100), (100, 1000)] {
		for step in 0..=25 {
			let old = vec![(old, PCR_HZ / 50); 150 + step];
			let intervals = [old, vec![(new, PCR_HZ / 50); 150]].concat();
			let verdicts = verdicts(0, &intervals);
			assert!(!verdicts.contains(&Verdict::Variable), "{new} {step}");
			let settled = verdicts.last().unwrap().constant().unwrap();
			let new = rate(new, PCR_HZ / 50);
			assert!(settled.abs_diff(new) * 100 <= new, "{new} {step}: {settled}");
		}
	}
}

/// The rare outliers of a hardware multiplexer are no cadence, even a slow one.
#[test]
fn a_slow_cadence_is_variable_at_every_phase() {
	for cadence in [[25; 11].as_slice(), &[87; 7], &[12; 5]] {
		for odd in [cadence[0] + 3 + cadence[0] / 40, cadence[0] / 2] {
			let intervals: Vec<_> = cadence
				.iter()
				.chain([&odd])
				.cycle()
				.take(240)
				.map(|&packets| (packets, PCR_HZ / 60))
				.collect();
			for phase in (0..SAMPLE).step_by(900_000) {
				let verdicts = verdicts(phase, &intervals);
				assert_eq!(verdicts.last(), Some(&Verdict::Variable), "{cadence:?} {odd} {phase}");
				assert!(verdicts.iter().all(|verdict| verdict.constant().is_none()));
			}
		}
	}
}

/// A key frame each second is seldom, but no jitter.
#[test]
fn a_rare_large_burst_is_variable() {
	let intervals: Vec<_> = (0..180)
		.map(|at| (if at % 60 == 0 { 100 } else { 20 }, PCR_HZ / 60))
		.collect();
	assert_eq!(verdicts(0, &intervals).last(), Some(&Verdict::Variable));
}

/// PCRs so close that a sample has more outliers than it keeps.
#[test]
fn a_dense_cadence_is_variable() {
	let intervals: Vec<_> = (0..3000)
		.map(|at| (if at % 6 == 0 { 200 } else { 160 }, PCR_HZ / 250))
		.collect();
	assert_eq!(verdicts(0, &intervals).last(), Some(&Verdict::Variable));
	let constant = vec![(160, PCR_HZ / 250); 3000];
	assert_eq!(
		verdicts(0, &constant).last(),
		Some(&Verdict::Constant(rate(160, PCR_HZ / 250)))
	);
}

/// [`WAIT`] from any PCR, and an interval more, measures a rate, over the wrap too.
#[test]
fn a_rate_takes_no_longer_than_the_wait() {
	let wait = WAIT.as_nanos() as u64 * 27 / 1000;
	let intervals = vec![CBR; wait.div_ceil(CBR.1) as usize + 1];
	for step in 0..200 {
		let pcr = (PCR_WRAP - 3 * PCR_HZ / 2 + step * 300_007) % PCR_WRAP;
		// The last sample before the wrap is up to a half second longer.
		let longer = usize::from(pcr >= PCR_WRAP - 2 * SAMPLE || pcr + wait >= PCR_WRAP) * 19;
		let intervals = [intervals.as_slice(), &vec![CBR; longer]].concat();
		assert_eq!(verdicts(pcr, &intervals).last(), Some(&Verdict::Constant(2_499_999)));
	}
}

proptest::proptest! {
	/// Whatever the packets do, receivers that join between the same half seconds agree on every
	/// verdict from the first.
	#[test]
	fn the_starting_pcr_changes_no_verdict(
		pcr in proptest::prelude::prop_oneof![0..PCR_WRAP, PCR_WRAP - 4 * PCR_HZ..PCR_WRAP],
		steady in 1u64..200,
		intervals in proptest::collection::vec((0u64..8, 1..PCR_HZ / 10), 60..200),
	) {
		let intervals: Vec<_> = intervals.into_iter().map(|(more, ticks)| (steady + more / 7, ticks)).collect();
		let slot = |pcr: u64| (pcr % PCR_WRAP / SAMPLE).min(PCR_WRAP / SAMPLE - 1);
		let whole = verdicts(pcr, &intervals);
		let mut from = pcr;
		for start in 1..intervals.len() {
			from += intervals[start - 1].1;
			if slot(from) != slot(pcr) || pcr % SAMPLE == 0 {
				break;
			}
			proptest::prop_assert_eq!(&whole[start..], &verdicts(from % PCR_WRAP, &intervals[start..])[..]);
		}
	}
}
