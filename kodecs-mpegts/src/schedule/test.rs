use std::collections::{BTreeMap, HashMap};

use proptest::prelude::*;

use super::*;
use crate::engine::grid_pcr;

/// How many slots after the one its first program tables finish in a timeline that opens holds what a
/// reader places on the program clock.
const OPENING: u128 = 2;

/// How many slots a gap is backfilled by at most.
const BACKFILL: u128 = 40;

impl Pace {
	/// `rate` counted from the start of a timeline `origin` ahead of the media's.
	fn new(rate: u64, origin: Duration) -> Self {
		Self(engine::starts(rate, origin.as_nanos()))
	}

	fn pcr(&self, index: u128) -> u128 {
		let before = engine::before(index, self.0.from, self.0.at, self.0.rate);
		engine::paced_pcr(before, self.0.at, self.0.rate)
	}
}

/// `packets` rewritten so the first carries the PCR `ticks`, if they are the export's own.
fn with_pcr(packets: &[u8], ticks: u64) -> Option<Vec<u8>> {
	let mut out = Vec::new();
	engine::with_pcr(packets, ticks, &mut out).ok()?.then_some(out)
}

fn payload(packet: &[u8]) -> &[u8] {
	&packet[engine::body(packet)..]
}

/// The bytes of a packet that the multiplex buffer passes into the elementary buffer.
fn elementary(packet: &[u8]) -> &[u8] {
	&packet[engine::elementary(packet)..]
}

/// How often the grid repeats the tables, in slots.
const REPEAT_SLOTS: u128 = TABLE_REPEAT.as_nanos() / PCR_INTERVAL.as_nanos();
/// One packet in bits.
const BITS: u128 = crate::packet::PACKET_SIZE as u128 * 8;

/// Rsys at a multiplex `rate` (ISO 13818-1 2.4.2.3).
fn system_rate(rate: u64) -> u128 {
	(u128::from(rate) / 500).max(80_000)
}

/// A unit of `count` packets on PID `pid`.
fn unit(pid: u8, count: usize) -> Vec<u8> {
	let mut packet = [0u8; crate::packet::PACKET_SIZE];
	packet[0] = 0x47;
	packet[2] = pid;
	packet[3] = 0x10;
	packet.repeat(count)
}

fn timing(ms: u64) -> Timing {
	Timing {
		by: self::ms(ms),
		decode: self::ms(ms),
	}
}

fn ms(ms: u64) -> Duration {
	Duration::from_millis(ms)
}

/// The program tables `packets` carry, their clock on PID `clock`.
fn psi(packets: Vec<u8>, clock: u16) -> Arc<Psi> {
	Arc::new(Psi::new(packets, Pid(clock)).unwrap())
}

/// A PAT and a PMT on PID 100 of a packet each, the clock on PID 1, for output at `rate`.
fn tables(rate: Option<u64>) -> Tables {
	Tables::new(psi([unit(0, 1), unit(100, 1)].concat(), 1), rate)
}

/// [`tables`] that list `added` for the first time.
fn adding(rate: Option<u64>, added: u16) -> Tables {
	Tables {
		added: vec![Pid(added)],
		..tables(rate)
	}
}

/// 40 packets per slot, the clock packet included.
const RATE: u64 = 40 * PACKET;
/// A decoder buffer's reach past every window here, so the window bounds how far ahead a
/// unit goes.
const REACH: Duration = Duration::from_secs(1);
/// A video-like buffer: far more than a slot passes on, and a large decoder buffer.
const VIDEO: Buffer = Buffer::new(100_000_000).with_decoder(1_000_000, REACH);

/// Every slot until the schedule is empty: (index, packets per PID, nulls).
fn drain(schedule: &mut Schedule) -> Vec<(u128, HashMap<Pid, usize>, usize)> {
	let mut slots = Vec::new();
	while let Some(slot) = schedule.next(None).unwrap() {
		let mut per_pid = HashMap::new();
		for packet in slot.packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0 {
			*per_pid.entry(pid(packet)).or_default() += 1;
		}
		slots.push((slot.index, per_pid, slot.nulls));
	}
	slots
}

/// Check actual wire positions against the receiver's transport buffer, clock included,
/// and count the packets' worth of payload PID 1 sent.
fn checked_transport(schedule: &mut Schedule, clock: u8) -> usize {
	let rate = schedule.rate().unwrap();
	let rx = schedule.core.buffer(1).unwrap().rx.rate;
	let mut null = unit(0, 1);
	(null[1], null[2]) = (0x1f, 0xff);
	let (mut fill, mut previous, mut sent) = (0.0f64, None::<f64>, 0);
	while let Some(mut slot) = schedule.next(None).unwrap() {
		sent += slot
			.packets
			.as_chunks::<{ crate::packet::PACKET_SIZE }>()
			.0
			.iter()
			.filter(|packet| pid(*packet) == Pid(1))
			.map(|packet| payload(packet).len())
			.sum::<usize>();
		for (position, packet) in slot
			.layout(packet(&unit(clock, 1)), packet(&null))
			.0
			.chunks(188)
			.enumerate()
		{
			let at = packet_start(slot.pcr, rate as f64) + position as f64 * 1504.0 / rate as f64;
			if let Some(previous) = previous {
				fill = (fill - (at - previous) * rx as f64 / 8.0).max(0.0);
			}
			previous = Some(at);
			if pid(packet) == Pid(1) {
				fill += 188.0;
			}
			assert!(fill <= 512.001, "PID1 transport buffer holds {fill} bytes");
		}
	}
	sent / PAYLOAD
}

/// Every packet laid until the schedule is empty, opening each slot with `clock` unless it
/// is clocked, with when its first byte goes out.
fn wire(schedule: &mut Schedule, clock: &[u8]) -> Vec<(f64, Vec<u8>)> {
	let rate = schedule.rate().unwrap() as f64;
	let mut null = unit(0, 1);
	(null[1], null[2]) = (0x1f, 0xff);
	let mut out = Vec::new();
	while let Some(mut slot) = schedule.next(None).unwrap() {
		for (position, packet) in slot
			.layout(packet(clock), packet(&null))
			.0
			.chunks(crate::packet::PACKET_SIZE)
			.enumerate()
		{
			let at = packet_start(slot.pcr, rate) + position as f64 * 1504.0 / rate;
			out.push((at, packet.to_vec()));
		}
	}
	out
}

/// A placed picture five slots long, decoding a second out, shares the multiplex with a
/// unit due while it is still going out, rather than holding the rate until its last byte.
#[test]
fn a_placed_pes_yields_to_units_due_before_it_decodes() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(25));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.set_buffer(Pid(1), VIDEO).unwrap();
	let mut picture = unit(7, 200);
	picture[1] |= 0x40;
	schedule
		.push(Unit::placed(Pid(7), ms(50), ms(1_000), picture).with_keyframe(true))
		.unwrap();
	schedule
		.push(Unit::new(Pid(1), timing(100), unit(1, 30)).with_keyframe(true))
		.unwrap();
	let slots = drain(&mut schedule);
	let last = slots
		.iter()
		.filter(|(_, pids, _)| pids.contains_key(&Pid(1)))
		.map(|&(index, ..)| index)
		.max();
	assert!(
		last.is_some_and(|last| last <= slot(ms(100))),
		"the unit due at 100 ms goes out by slot {last:?}"
	);
	let sent: usize = slots.iter().filter_map(|(_, pids, _)| pids.get(&Pid(7))).sum();
	assert_eq!(sent, 200);
}

/// Tables leading a placed picture that decodes a second out go out by its placement, so
/// the tables leading a unit due sooner, which ride the same lane after them, are not held
/// past that unit's deadline.
#[test]
fn tables_leading_a_placed_pes_go_out_by_its_placement() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(25));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.set_clock(Pid(1));
	schedule.set_buffer(Pid(1), VIDEO).unwrap();
	let mut picture = unit(7, 200);
	picture[1] |= 0x40;
	schedule.lead(tables(Some(RATE)));
	schedule
		.push(Unit::placed(Pid(7), ms(50), ms(1_000), picture).with_keyframe(true))
		.unwrap();
	schedule.lead(tables(Some(RATE)));
	schedule
		.push(Unit::new(Pid(1), timing(100), unit(1, 30)).with_keyframe(true))
		.unwrap();
	let slots = drain(&mut schedule);
	let last = slots
		.iter()
		.filter(|(_, pids, _)| pids.contains_key(&Pid(1)))
		.map(|&(index, ..)| index)
		.max();
	assert!(
		last.is_some_and(|last| last <= slot(ms(100))),
		"the unit due at 100 ms goes out by slot {last:?}"
	);
	// The copies leading the units and the grid's while the picture is queued, each period
	// one and none while another is in Bsys.
	let tables: usize = slots.iter().filter_map(|(_, pids, _)| pids.get(&Pid(100))).sum();
	assert_eq!(tables, 3);
}

/// After a long silence, media keeps its send-ahead instead of riding the old clock.
#[test]
fn resumed_media_keeps_its_send_ahead() {
	for rate in [None, Some(RATE)] {
		for window in [Duration::ZERO, Duration::from_millis(500)] {
			let mut schedule = Schedule::<()>::new(window);
			schedule.set_rate(rate).unwrap();
			schedule.set_buffer(Pid(1), VIDEO).unwrap();
			for time in [1_000, 7_000] {
				schedule
					.push(Unit::new(Pid(1), timing(time), unit(1, 1)).with_keyframe(true))
					.unwrap();
			}
			let mut sent = Vec::new();
			while let Some(slot) = schedule.next(None).unwrap() {
				if !slot.packets.is_empty() {
					sent.push(slot.index);
				}
			}
			assert_eq!(sent.len(), 2);
			assert!(sent[1] >= slot(ms(7_000)).saturating_sub(ahead(Some(&VIDEO), slot(window))));
		}
	}
}

/// Advancing the known source horizon through silence skips slots without a delivery marker.
#[test]
fn a_source_stall_flags_only_skipped_slots() {
	for rate in [None, Some(RATE)] {
		let mut schedule = Schedule::<()>::new(Duration::ZERO);
		schedule.set_rate(rate).unwrap();
		schedule
			.push(Unit::new(Pid(1), timing(1_000), unit(1, 1)).with_keyframe(true))
			.unwrap();
		let mut slots = Vec::new();
		while let Some(slot) = schedule.next(None).unwrap() {
			slots.push((slot.index, slot.discontinuity));
		}
		for horizon in [1_500, 7_000, 13_000] {
			while let Some(slot) = schedule.next(Some(slot(ms(horizon)))).unwrap() {
				slots.push((slot.index, slot.discontinuity));
			}
		}
		assert!(!slots[0].1);
		for pair in slots.windows(2) {
			assert_eq!(pair[1].1, pair[1].0 > pair[0].0 + 1);
		}
		assert_eq!(slots.iter().filter(|slot| slot.1).count(), 2);
	}
}

/// A long silence ahead of a placed unit flags the PCR its clock jumps to, though the tables
/// leading the unit release slots before it.
#[test]
fn a_stall_flags_the_jump_to_the_tables_leading_a_placed_unit() {
	for rate in [None, Some(RATE)] {
		let mut schedule = Schedule::<()>::new(Duration::ZERO);
		schedule.set_rate(rate).unwrap();
		schedule.set_clock(Pid(1));
		let mut slots = Vec::new();
		for place in [ms(1_000), ms(10_000)] {
			schedule.lead(tables(rate));
			schedule
				.push(Unit::placed(Pid(7), place, place, unit(7, 1)).with_keyframe(true))
				.unwrap();
			while let Some(slot) = schedule.next(None).unwrap() {
				slots.push((slot.index, slot.discontinuity));
			}
		}
		let flagged: Vec<u128> = slots
			.iter()
			.filter(|(_, flag)| *flag)
			.map(|&(index, _)| index)
			.collect();
		let jumps: Vec<u128> = slots
			.windows(2)
			.filter(|pair| pair[1].0 > pair[0].0 + 1)
			.map(|pair| pair[1].0)
			.collect();
		assert_eq!(flagged, jumps, "rate {rate:?}");
	}
}

/// A timeline that opens holds a placed unit until a PCR interval has followed its first
/// tables, while the unit they lead goes out where it would have without the opening, padded
/// or not.
#[test]
fn an_opening_holds_placed_units_for_a_pcr_interval() {
	for rate in [None, Some(RATE)] {
		let first = |open: bool| {
			let mut schedule = Schedule::<()>::new(Duration::ZERO);
			schedule.set_rate(rate).unwrap();
			schedule.set_clock(Pid(1));
			schedule.set_buffer(Pid(1), VIDEO).unwrap();
			if open {
				schedule.open();
			}
			let mut section = unit(7, 1);
			section[1] |= 0x40;
			schedule
				.push(Unit::placed(Pid(7), Duration::ZERO, Duration::ZERO, section).with_prefix(1))
				.unwrap();
			schedule.lead(adding(rate, 1));
			schedule
				.push(Unit::new(Pid(1), timing(10), unit(1, 3)).with_keyframe(true))
				.unwrap();
			let slots = drain(&mut schedule);
			let on = |pid: u16| {
				slots
					.iter()
					.find(|(_, pids, _)| pids.contains_key(&Pid(pid)))
					.map(|&(index, ..)| index)
			};
			(on(100).unwrap(), on(1).unwrap(), on(7).unwrap())
		};
		let (tables, media, placed) = first(true);
		assert_eq!(placed, tables + OPENING, "{rate:?}");
		let (_, before, early) = first(false);
		assert_eq!(media, before, "{rate:?}: the media keeps its slot");
		assert!(early < placed, "{rate:?}: without the opening it goes in slot {early}");
	}
}

/// SI goes out once the opening's PCR interval has, without holding back the media, padded or not.
#[test]
fn si_follows_the_opening_without_the_media() {
	for rate in [None, Some(RATE)] {
		let mut schedule = Schedule::<()>::new(Duration::ZERO);
		schedule.set_rate(rate).unwrap();
		schedule.set_clock(Pid(1));
		schedule.set_buffer(Pid(1), VIDEO).unwrap();
		schedule.open();
		schedule
			.set_si((Pid(0x11), 0x42), Si::once(unit(0x11, 1)), Duration::ZERO)
			.unwrap();
		schedule.lead(adding(rate, 1));
		schedule
			.push(Unit::new(Pid(1), timing(10), unit(1, 3)).with_keyframe(true))
			.unwrap();
		let slots = drain(&mut schedule);
		let on = |pid: u16| {
			slots
				.iter()
				.find(|(_, pids, _)| pids.contains_key(&Pid(pid)))
				.map(|&(index, ..)| index)
		};
		assert_eq!((on(100), on(1)), (Some(0), Some(0)), "{rate:?}");
		assert_eq!(on(0x11), Some(OPENING), "{rate:?}");
	}
}

/// A gap after the first frames skips no slot of the opening's PCR interval, so SI sent once goes out
/// after consecutive PCRs rather than after a jump the reader cannot measure, padded or not.
#[test]
fn si_follows_the_opening_across_a_gap() {
	for rate in [None, Some(RATE)] {
		let mut schedule = Schedule::<()>::new(Duration::ZERO);
		schedule.set_rate(rate).unwrap();
		schedule.set_clock(Pid(1));
		schedule.set_buffer(Pid(1), VIDEO).unwrap();
		schedule.open();
		schedule
			.set_si((Pid(0x11), 0x42), Si::once(unit(0x11, 1)), Duration::ZERO)
			.unwrap();
		schedule.lead(adding(rate, 1));
		schedule
			.push(Unit::new(Pid(1), timing(10), unit(1, 1)).with_keyframe(true))
			.unwrap();
		// The next frame is ten seconds out, far past a skip.
		let known = Some(400);
		let mut indexes = Vec::new();
		let mut held = None;
		while let Some(slot) = schedule.next(known).unwrap() {
			indexes.push(slot.index);
			if slot
				.packets
				.as_chunks::<{ crate::packet::PACKET_SIZE }>()
				.0
				.iter()
				.any(|packet| pid(packet) == Pid(0x11))
			{
				held = Some(slot.index);
				break;
			}
		}
		assert_eq!(held, Some(OPENING), "{rate:?}: slots {indexes:?}");
		assert_eq!(indexes, (0..=OPENING).collect::<Vec<_>>(), "{rate:?}");
	}
}

/// A PAT and a PMT on PID 100 of `count` packets, each packet marked `mark`.
fn marked_tables(mark: u8, count: usize) -> Vec<u8> {
	let mut packets = [unit(0, 1), unit(100, count)].concat();
	for packet in packets.as_chunks_mut::<{ crate::packet::PACKET_SIZE }>().0 {
		packet[4] = mark;
	}
	packets
}

/// The mark of each table packet laid in `slot`.
fn table_marks(slot: &Slot) -> Vec<u8> {
	slot.packets
		.as_chunks::<{ crate::packet::PACKET_SIZE }>()
		.0
		.iter()
		.filter(|packet| matches!(pid(*packet), Pid(0) | Pid(100)))
		.map(|packet| packet[4])
		.collect()
}
/// Each copy lays the version it was led with, in the order they were led, and tells the caller which
/// it put in force as it finishes, though too large for Bsys to take at once.
#[test]
fn each_copy_lays_the_version_it_was_led_with() {
	for rate in [None, Some(RATE)] {
		let mut schedule = Schedule::<()>::new(Duration::from_secs(1));
		schedule.set_rate(rate).unwrap();
		schedule.set_clock(Pid(1));
		schedule.set_buffer(Pid(1), VIDEO).unwrap();
		let versions = [1, 2, 3].map(|mark| psi(marked_tables(mark, 12), 1));
		for (psi, ms) in versions.iter().zip([500, 600, 700]) {
			schedule.lead(Tables::new(psi.clone(), rate));
			schedule
				.push(Unit::new(Pid(1), timing(ms), unit(1, 1)).with_keyframe(true))
				.unwrap();
		}
		let (mut marks, mut put) = (Vec::new(), Vec::new());
		while let Some(slot) = schedule.next(None).unwrap() {
			marks.extend(table_marks(&slot));
			put.extend(slot.tables);
		}
		marks.dedup();
		assert_eq!(marks, [1, 2, 3], "{rate:?}");
		assert!(put == versions, "{rate:?}: {} versions put in force", put.len());
	}
}

/// Under a mux rate, the grid's repeats never cost a deadline: every export that keeps its
/// deadlines without them keeps them with them, however short the send-ahead, large or
/// revised the tables, frequent the copies the media leads, or changed the rate.
#[test]
fn repeats_cost_no_deadline() {
	const AUDIO: Buffer = Buffer::new(2_000_000).with_decoder(3_584, Duration::from_millis(40));
	// Audio of a packet every 20 or 10 ms, or all-keyframe video at 25 fps of 8, 20 or 60
	// packets a frame, the last near the rate.
	let media = [
		(AUDIO, 20, 1),
		(AUDIO, 10, 1),
		(VIDEO, 40, 8),
		(VIDEO, 40, 20),
		(VIDEO, 40, 60),
	];
	// The media leads a copy every 500 ms, at keyframes every 200 ms, at a keyframe 40 ms
	// after each 500 ms copy, every 40 ms, or with every frame.
	let cadences: [fn(u64) -> bool; 5] = [
		|ms| ms % 500 == 0,
		|ms| ms % 200 == 0,
		|ms| ms % 500 == 0 || ms % 500 == 40,
		|ms| ms % 40 == 0,
		|_| true,
	];
	// Every 515 ms from 1 s, each landing elsewhere in its repeat period, the tables stay as
	// they are, swap with a PMT of 12, 8 or 1 packets, or the rate doubles and halves.
	#[derive(Clone, Copy, Debug)]
	enum Change {
		None,
		Resize(usize),
		Rate,
	}
	let changes = [
		Change::None,
		Change::Resize(12),
		Change::Resize(8),
		Change::Resize(1),
		Change::Rate,
	];
	struct Case {
		delay: Duration,
		count: usize,
		media: (Buffer, u64, usize),
		cadence: usize,
		change: Change,
	}
	// The error a run ends with, if any, and the PAT packets it laid.
	let run = |case: &Case, grid: bool| {
		let (buffer, step, size) = case.media;
		let mut schedule = Schedule::<()>::new(case.delay);
		schedule.core.repeats(grid);
		schedule.set_rate(Some(RATE)).unwrap();
		schedule.set_clock(Pid(1));
		schedule.set_buffer(Pid(1), buffer).unwrap();
		let version = |mark: u8, count: usize| psi(marked_tables(mark, count), 1);
		let mut psi = version(1, case.count);
		let (mut mark, mut rate, mut pats) = (1, RATE, 0);
		for ms in (0..5_000).step_by(step as usize) {
			let changed = ms >= 1_000 && (ms - 1_000) % 515 < step;
			if changed {
				mark += 1;
				match case.change {
					Change::None => {}
					Change::Resize(to) => {
						let count = if mark % 2 == 0 { to } else { case.count };
						psi = version(mark, count);
					}
					Change::Rate => rate = if rate == RATE { 2 * RATE } else { RATE },
				}
			}
			if cadences[case.cadence](ms) || changed {
				schedule.lead(Tables::new(psi.clone(), Some(rate)));
			}
			schedule
				.push(Unit::new(Pid(1), timing(ms), unit(1, size)).with_keyframe(true))
				.unwrap();
			loop {
				match schedule.next(Some(slot(self::ms(ms)))) {
					Ok(Some(slot)) => {
						let packets = slot.packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0;
						pats += packets.iter().filter(|packet| pid(*packet) == Pid(0)).count();
					}
					Ok(None) => break,
					Err(err) => return (Some(err.to_string()), pats),
				}
			}
		}
		(None, pats)
	};
	let mut cases = Vec::new();
	for delay in [Duration::ZERO, Duration::from_millis(40), Duration::from_secs(1)] {
		for count in [1, 2, 3, 6] {
			for media in media {
				for cadence in 0..cadences.len() {
					cases.extend(changes.map(|change| Case {
						delay,
						count,
						media,
						cadence,
						change,
					}));
				}
			}
		}
	}
	let mut failed = Vec::new();
	for case in &cases {
		let (without, _) = run(case, false);
		let (with, pats) = run(case, true);
		let codex = case.media.2 == 8 && case.count == 1 && case.cadence == 3 && matches!(case.change, Change::None);
		let name = || {
			let (_, step, _) = case.media;
			format!(
				"{:?}, a {}-packet PMT, a frame every {step} ms, cadence {}, {:?}",
				case.delay, case.count, case.cadence, case.change
			)
		};
		// The video leading a copy with each frame at 25 fps completes without them.
		assert!(!codex || without.is_none(), "{}: {without:?}", name());
		// Ten copies are the media's; the tables also repeat on the grid.
		if with.is_none() && case.count == 1 && case.cadence == 0 && matches!(case.change, Change::None) {
			assert!(pats > 40, "{}: {pats} PATs", name());
		}
		if let (None, Some(err)) = (without, with) {
			failed.push(format!("{}: {err}", name()));
		}
	}
	assert!(failed.is_empty(), "{failed:#?}");
}

/// The slots a copy of a PAT and a `count`-packet PMT stays in Bsys under a mux `rate`, at
/// its Rsys floor, which a copy due meanwhile adds nothing to.
fn padded_drain(rate: Option<u64>, count: usize) -> u128 {
	let drain = ((1 + count) * crate::packet::PACKET_SIZE) as u128 * 8 * 1_000_000_000 / system_rate(0);
	rate.map_or(0, |_| drain.div_ceil(PCR_INTERVAL.as_nanos()))
}

/// With the clock running, the grid repeats the tables in force each [`TABLE_REPEAT`]
/// between the copies the media leads, and only while media is still to go out, whether
/// drained to the source's horizon or to the end, as at a switch. A PMT spanning several
/// packets repeats too, padded or not, well inside TR 101 290's 500 ms.
#[test]
fn the_grid_repeats_the_tables_while_media_flows() {
	let horizons = [None, Some(slot(ms(4_000)))];
	for (rate, known, count) in [None, Some(RATE)]
		.into_iter()
		.flat_map(|rate| horizons.map(|known| (rate, known)))
		.flat_map(|(rate, known)| [1, 2, 6].map(|count| (rate, known, count)))
	{
		let mut schedule = Schedule::<()>::new(Duration::ZERO);
		schedule.set_rate(rate).unwrap();
		schedule.set_clock(Pid(1));
		schedule.set_buffer(Pid(1), VIDEO).unwrap();
		let psi = psi(marked_tables(1, count), 1);
		for ms in (0..2_000).step_by(40) {
			if ms % 1_000 == 0 {
				schedule.lead(Tables::new(psi.clone(), rate));
			}
			schedule
				.push(Unit::new(Pid(1), timing(ms), unit(1, 1)).with_keyframe(ms % 1_000 == 0))
				.unwrap();
		}
		let mut pats = Vec::new();
		let mut last = 0;
		while let Some(slot) = schedule.next(known).unwrap() {
			let packets = slot.packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0;
			if packets.iter().any(|packet| pid(packet) == Pid(0)) {
				pats.push(slot.index);
			}
			if packets.iter().any(|packet| pid(packet) == Pid(1)) {
				last = slot.index;
			}
		}
		assert!(
			pats.len() > 2,
			"{rate:?} {known:?} {count}: the grid repeats the tables"
		);
		for pair in pats.windows(2) {
			let apart = pair[1] - pair[0];
			assert!(
				apart <= REPEAT_SLOTS + padded_drain(rate, count),
				"{rate:?} {known:?} {count}: tables {pair:?} slots apart"
			);
			assert!(
				apart * PCR_INTERVAL.as_nanos() < Duration::from_millis(500).as_nanos(),
				"{rate:?} {known:?} {count}: past TR 101 290's limit"
			);
		}
		assert!(
			*pats.last().unwrap() <= last,
			"{rate:?} {known:?} {count}: the clock runs on with no tables"
		);
	}
}

/// The packets of a three-packet SI section on PID 0x11, its first starting it.
fn si_section() -> Vec<u8> {
	let mut packets = unit(0x11, 3);
	packets[1] = 0x40;
	packets[4..13].copy_from_slice(&[0, 0x42, 0xf0, 0x20, 0, 1, 0xc1, 0, 0]);
	packets
}

/// Video going out a second ahead of its decode time, then audio alone going out barely ahead: an SI
/// table repeats at its period throughout, and the sections on the PID never interleave.
#[test]
fn the_grid_repeats_si_across_a_send_ahead_spread() {
	const AUDIO: Buffer = Buffer::new(2_000_000).with_decoder(3_584, Duration::from_millis(40));
	for rate in [None, Some(RATE)] {
		let mut schedule = Schedule::<()>::new(Duration::from_secs(2));
		schedule.set_rate(rate).unwrap();
		schedule.set_clock(Pid(1));
		schedule.set_buffer(Pid(1), VIDEO).unwrap();
		schedule.set_buffer(Pid(2), AUDIO).unwrap();
		let si = Si::new(si_section(), Duration::from_millis(500));
		schedule.set_si((Pid(0x11), 0x42), si, Duration::ZERO).unwrap();
		schedule.lead(tables(rate));
		for ms in (0..6_000).step_by(40) {
			let (pid, media) = if ms < 2_000 { (1, unit(1, 2)) } else { (2, unit(2, 1)) };
			schedule
				.push(Unit::new(Pid(pid), timing(ms), media).with_keyframe(ms == 0))
				.unwrap();
		}
		let (mut copies, mut last, mut open) = (Vec::new(), 0, 0);
		while let Some(slot) = schedule.next(None).unwrap() {
			for packet in slot.packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0 {
				match pid(packet) {
					Pid(0x11) if packet[1] & 0x40 != 0 => {
						assert_eq!(open, 0, "{rate:?}: a section begins inside another");
						copies.push(slot.index);
						open = 2;
					}
					Pid(0x11) => {
						assert!(open > 0, "{rate:?}: a section continues none");
						open -= 1;
					}
					Pid(2) => last = slot.index,
					_ => {}
				}
			}
		}
		let audio = copies.iter().filter(|&&index| index > slot(ms(1_000))).count();
		assert!(audio > 4, "{rate:?}: the SI repeats while the audio flows");
		copies.push(last);
		for pair in copies.windows(2) {
			assert!(
				(pair[1] - pair[0]) * PCR_INTERVAL.as_nanos() < ms(1_000).as_nanos(),
				"{rate:?}: SI {pair:?} slots apart, past its 1 s limit"
			);
		}
	}
}

/// A revision set while audio goes out barely ahead, after video that went out far ahead, of either of
/// the table's two sub-tables: the grid repeats the version in force until the revision's time, and
/// never the revision before it or the old version after it.
#[test]
fn the_grid_repeats_si_in_force_across_a_revision() {
	const AUDIO: Buffer = Buffer::new(2_000_000).with_decoder(3_584, Duration::from_millis(40));
	const REVISED: u64 = 2_960;
	for (rate, sub) in [None, Some(RATE)]
		.into_iter()
		.flat_map(|rate| [0, 1].map(|sub| (rate, sub)))
	{
		// Two sub-tables (extensions 1 and 0x201), the revision bumping `sub`'s version.
		let section = |revised: bool| {
			let mut packets = [si_section(), si_section()].concat();
			packets[crate::packet::PACKET_SIZE * 3 + 8] = 2;
			packets[crate::packet::PACKET_SIZE * 3 * sub + 10] |= u8::from(revised) << 1;
			packets
		};
		let si = |revised: bool| Si::new(section(revised), Duration::from_millis(500));
		let mut schedule = Schedule::<()>::new(Duration::from_secs(2));
		schedule.set_rate(rate).unwrap();
		schedule.set_clock(Pid(1));
		schedule.set_buffer(Pid(1), VIDEO).unwrap();
		schedule.set_buffer(Pid(2), AUDIO).unwrap();
		schedule.set_si((Pid(0x11), 0x42), si(false), Duration::ZERO).unwrap();
		schedule.lead(tables(rate));
		for ms in (0..6_000).step_by(40) {
			let (on, media) = if ms < 2_000 { (1, unit(1, 2)) } else { (2, unit(2, 1)) };
			if ms == REVISED {
				schedule.set_si((Pid(0x11), 0x42), si(true), self::ms(ms)).unwrap();
			}
			schedule
				.push(Unit::new(Pid(on), timing(ms), media).with_keyframe(ms == 0))
				.unwrap();
		}
		let (mut copies, mut last, mut revised) = (Vec::new(), 0, None);
		while let Some(slot) = schedule.next(None).unwrap() {
			for packet in slot.packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0 {
				match pid(packet) {
					Pid(0x11) if packet[1] & 0x40 != 0 => {
						if usize::from(packet[8] / 2) == sub {
							let new = packet[10] & 0x02 != 0;
							assert!(
								new || revised.is_none(),
								"{rate:?} {sub}: the old version follows the revision"
							);
							if new && revised.is_none() {
								revised = Some(slot.index);
							}
						}
						if packet[8] == 0 {
							copies.push(slot.index);
						}
					}
					Pid(2) => last = slot.index,
					_ => {}
				}
			}
		}
		assert!(
			revised.is_some_and(|index| (slot(ms(REVISED))..slot(ms(REVISED)) + 3).contains(&index)),
			"{rate:?} {sub}: the revision goes out in slot {revised:?}, away from its time"
		);
		copies.push(last);
		for pair in copies.windows(2) {
			assert!(
				(pair[1] - pair[0]) * PCR_INTERVAL.as_nanos() < ms(1_000).as_nanos(),
				"{rate:?} {sub}: SI {pair:?} slots apart, past its 1 s limit"
			);
		}
	}
}

/// The grid repeats the tables from the period after the copy flagging a break.
#[test]
fn the_grid_repeats_on_after_the_flagged_copy() {
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.set_clock(Pid(1));
	schedule.set_buffer(Pid(1), VIDEO).unwrap();
	let psi = Psi::new(marked_tables(1, 1), Pid(1)).unwrap();
	let psi = Arc::new(psi.with_break(marked_tables(2, 1)).unwrap());
	for ms in (0..2_000).step_by(40) {
		if ms % 1_000 == 0 {
			schedule.lead(Tables::new(psi.clone(), Some(RATE)));
		}
		schedule
			.push(Unit::new(Pid(1), timing(ms), unit(1, 1)).with_keyframe(ms % 1_000 == 0))
			.unwrap();
	}
	let mut pats = Vec::new();
	while let Some(slot) = schedule.next(Some(slot(ms(4_000)))).unwrap() {
		let packets = slot.packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0;
		if packets.iter().any(|packet| pid(packet) == Pid(0)) {
			pats.push(slot.index);
		}
	}
	assert!(pats.len() > 2, "the grid repeats the tables");
	for pair in pats.windows(2) {
		assert!(
			pair[1] - pair[0] <= REPEAT_SLOTS + padded_drain(Some(RATE), 1),
			"tables {pair:?} slots apart"
		);
	}
}

/// Unpadded, no copy of the tables interrupts another part-way through a section: the grid's
/// repeats and the copies the media leads lay each PMT whole before the next begins, however
/// they share the slots, whatever the send-ahead window, and with a frame falling due late.
#[test]
fn no_copy_interrupts_another_unpadded() {
	let every: Vec<u64> = (0..2_000).step_by(40).collect();
	let late: Vec<u64> = [0, 40, 50].into_iter().chain((80..2_000).step_by(40)).collect();
	let leads = [
		every.clone(),
		vec![0, 1_000, 1_040],
		vec![0, 40, 50, 1_000],
		vec![0, 120, 130, 140],
	];
	let mut cases = Vec::new();
	for window in [0, 100, 500, 1_000] {
		for count in [2, 6, 11, 20, 60] {
			for frames in [&every, &late] {
				cases.extend(leads.iter().map(|leads| (window, count, frames, leads)));
			}
		}
	}
	for (window, count, frames, leads) in cases {
		let mut schedule = Schedule::<()>::new(Duration::from_millis(window));
		schedule.set_clock(Pid(1));
		schedule.set_buffer(Pid(1), VIDEO).unwrap();
		// Each PMT packet carries its place in the section.
		let mut packets = marked_tables(1, count);
		for (n, packet) in packets
			.as_chunks_mut::<{ crate::packet::PACKET_SIZE }>()
			.0
			.iter_mut()
			.enumerate()
		{
			packet[5] = n.saturating_sub(1) as u8;
		}
		let psi = psi(packets, 1);
		for &ms in frames {
			if leads.contains(&ms) {
				schedule.lead(Tables::new(psi.clone(), None));
			}
			schedule
				.push(Unit::new(Pid(1), timing(ms), unit(1, 1)).with_keyframe(ms % 1_000 == 0))
				.unwrap();
		}
		let mut places = Vec::new();
		while let Some(slot) = schedule.next(Some(slot(ms(4_000)))).unwrap() {
			let packets = slot.packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0;
			places.extend(
				packets
					.iter()
					.filter(|packet| pid(*packet) == Pid(100))
					.map(|packet| packet[5]),
			);
		}
		assert!(places.len() > count, "{window} {count} {leads:?}: the tables repeat");
		let interrupted = places
			.iter()
			.enumerate()
			.position(|(n, &place)| usize::from(place) != n % count);
		assert_eq!(interrupted, None, "{window} {count} {leads:?}: {places:?}");
	}
}

/// Unpadded, a slot lays each version of the tables once, however many copies the media and
/// the grid queue for it, since it lays them back to back; a revision still goes out, and
/// the tables keep repeating.
#[test]
fn a_slot_lays_each_version_once_unpadded() {
	for window in [0, 100, 1_000] {
		let mut schedule = Schedule::<()>::new(Duration::from_millis(window));
		schedule.set_clock(Pid(1));
		schedule.set_buffer(Pid(1), VIDEO).unwrap();
		let mut psi = psi(marked_tables(1, 1), 1);
		let (mut versions, mut periods, mut media) = (Vec::new(), Vec::new(), 0);
		let mut lay = |schedule: &mut Schedule, horizon: u64| {
			while let Some(slot) = schedule.next(Some(slot(ms(horizon)))).unwrap() {
				let mut marks = table_marks(&slot);
				let laid = marks.len();
				marks.dedup();
				assert_eq!(
					laid,
					2 * marks.len(),
					"{window} ms, slot {}: {:?}",
					slot.index,
					table_marks(&slot)
				);
				if !marks.is_empty() {
					periods.push(slot.index / REPEAT_SLOTS);
				}
				if slot
					.packets
					.as_chunks::<{ crate::packet::PACKET_SIZE }>()
					.0
					.iter()
					.any(|packet| pid(packet) == Pid(1))
				{
					media = slot.index / REPEAT_SLOTS;
				}
				versions.extend(marks);
			}
		};
		// A frame every 10 ms, each leading a copy, and a revision at 1 s.
		for ms in (0..2_000).step_by(10) {
			if ms == 1_000 {
				psi = self::psi(marked_tables(2, 1), 1);
			}
			schedule.lead(Tables::new(psi.clone(), None));
			schedule
				.push(Unit::new(Pid(1), timing(ms), unit(1, 1)).with_keyframe(ms % 1_000 == 0))
				.unwrap();
			lay(&mut schedule, ms);
		}
		lay(&mut schedule, 4_000);
		// While the media flows, every repeat period still carries a copy.
		periods.dedup();
		assert_eq!(periods, (0..=media).collect::<Vec<_>>(), "{window} ms");
		assert!(
			versions.contains(&1) && versions.contains(&2),
			"{window} ms: {versions:?}"
		);
	}
}

/// Only the first copy of the tables to go out after a switch flags the break.
#[test]
fn only_the_first_tables_flag_the_break() {
	for rate in [None, Some(RATE)] {
		let mut schedule = Schedule::<()>::new(Duration::ZERO);
		schedule.set_rate(rate).unwrap();
		schedule.set_clock(Pid(1));
		schedule.set_buffer(Pid(1), VIDEO).unwrap();
		let psi = Psi::new(marked_tables(1, 1), Pid(1)).unwrap();
		let psi = Arc::new(psi.with_break(marked_tables(2, 1)).unwrap());
		for ms in [10, 20] {
			schedule.lead(Tables::new(psi.clone(), rate));
			schedule
				.push(Unit::new(Pid(1), timing(ms), unit(1, 1)).with_keyframe(true))
				.unwrap();
		}
		let mut marks = Vec::new();
		while let Some(slot) = schedule.next(None).unwrap() {
			marks.extend(table_marks(&slot));
		}
		assert_eq!(marks, [2, 2, 1, 1], "{rate:?}");
	}
}
/// A version of an SI table that takes more than one slot to go out finishes before the next begins,
/// and a version overtaken before any of it went out never does.
#[test]
fn an_si_copy_on_its_way_finishes_before_the_next_version() {
	for rate in [None, Some(RATE)] {
		let mut schedule = Schedule::<()>::new(Duration::ZERO);
		schedule.set_rate(rate).unwrap();
		schedule.set_clock(Pid(1));
		schedule.set_buffer(Pid(1), VIDEO).unwrap();
		for (version, at) in [(1, 0), (2, 25), (3, 50)] {
			let mut packets = unit(0x11, 100);
			for packet in packets.chunks_mut(crate::packet::PACKET_SIZE) {
				packet[4] = version;
			}
			schedule.set_si((Pid(0x11), 0x42), Si::once(packets), ms(at)).unwrap();
		}
		schedule.lead(adding(rate, 1));
		for at in (10..2_000).step_by(40) {
			schedule.push(Unit::new(Pid(1), timing(at), unit(1, 1))).unwrap();
		}
		let mut versions = Vec::new();
		while let Some(slot) = schedule.next(None).unwrap() {
			let packets = slot.packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0;
			versions.extend(
				packets
					.iter()
					.filter(|packet| pid(*packet) == Pid(0x11))
					.map(|packet| packet[4]),
			);
		}
		// Unpadded, a slot takes the first whole, as nothing paces it.
		let skipped = versions.iter().filter(|&&version| version == 2).count();
		assert_eq!(skipped, if rate.is_some() { 0 } else { skipped }, "{rate:?}");
		assert_eq!(
			versions.iter().filter(|&&version| version == 1).count(),
			100,
			"{rate:?}"
		);
		assert_eq!(
			versions.iter().filter(|&&version| version == 3).count(),
			100,
			"{rate:?}"
		);
		assert!(versions.is_sorted(), "{rate:?}: {versions:?}");
	}
}

/// Copies of a table that ride different PIDs' media keep their versions in order: the old one never
/// follows the one that replaced it, though the audio beside it goes out well after the video that
/// brought the new one was pushed.
/// https://github.com/moq-dev/kodecs/issues/492
#[test]
fn an_old_si_version_never_follows_its_replacement() {
	const AUDIO: Buffer = Buffer::new(2_000_000).with_decoder(3_584, Duration::from_millis(40));
	let video = VIDEO.with_decoder(1_000_000, ms(500));
	for rate in [None, Some(8_000_000)] {
		let mut schedule = Schedule::<()>::new(ms(500));
		schedule.set_rate(rate).unwrap();
		schedule.set_buffer(Pid(1), video).unwrap();
		schedule.set_buffer(Pid(2), AUDIO).unwrap();
		schedule.lead(tables(rate));
		let version = |version: u8| {
			let mut packets = unit(0x11, 1);
			packets[4] = version;
			Si::new(packets, ms(500))
		};
		let key = (Pid(0x11), 0x42);
		schedule.push(Unit::new(Pid(1), timing(100), unit(1, 1))).unwrap();
		schedule.set_si(key, version(1), ms(600)).unwrap();
		schedule
			.push(Unit::placed(Pid(2), ms(560), ms(600), unit(2, 1)))
			.unwrap();
		schedule.set_si(key, version(2), ms(640)).unwrap();
		for at in (640..2_000).step_by(40) {
			schedule.push(Unit::new(Pid(1), timing(at), unit(1, 1))).unwrap();
		}
		let mut versions = Vec::new();
		while let Some(slot) = schedule.next(None).unwrap() {
			let packets = slot.packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0;
			let sent = packets.iter().filter(|packet| pid(*packet) == Pid(0x11));
			versions.extend(sent.map(|packet| (packet[4], slot.index)));
		}
		assert!(versions.is_sorted(), "{rate:?}: {versions:?}");
		assert_eq!(versions[..2], [(1, 25), (2, 27)], "{rate:?}: {versions:?}");
	}
}

/// A version set for sooner than one still to take over replaces it.
#[test]
fn an_si_version_set_sooner_replaces_a_later_one() {
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	let key = (Pid(0x11), 0x42);
	for (version, at) in [(1, 0), (2, 1_000), (4, 1_500), (3, 500)] {
		let mut packets = unit(0x11, 1);
		packets[4] = version;
		schedule.set_si(key, Si::once(packets), ms(at)).unwrap();
	}
	for at in [100, 2_000] {
		schedule.push(Unit::new(Pid(1), timing(at), unit(1, 1))).unwrap();
	}
	let mut versions = Vec::new();
	while let Some(slot) = schedule.advance(None, true).unwrap() {
		let packets = slot.packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0;
		versions.extend(packets.iter().filter(|p| pid(*p) == key.0).map(|p| (p[4], slot.index)));
	}
	assert_eq!(versions.iter().map(|v| v.0).collect::<Vec<_>>(), [1, 3], "{versions:?}");
}

/// A clock that runs on without media carries no repeat of any table.
#[test]
fn no_table_repeats_without_media() {
	for rate in [None, Some(RATE)] {
		let mut schedule = Schedule::<()>::new(Duration::ZERO);
		schedule.set_rate(rate).unwrap();
		let si = Si::new(unit(0x11, 1), ms(100));
		schedule.set_si((Pid(0x11), 0x42), si, Duration::ZERO).unwrap();
		schedule.lead(tables(rate));
		schedule.push(Unit::new(Pid(1), timing(100), unit(1, 1))).unwrap();
		let mut last = None;
		for _ in 0..80 {
			let slot = schedule.advance(Some(1_000), true).unwrap().unwrap();
			if !slot.packets.is_empty() {
				last = Some(slot.index);
			}
		}
		assert_eq!(last, Some(3), "{rate:?}");
	}
}

/// Tables led for a unit due late hold up neither those led after them for one due sooner, nor that
/// unit, though a backlog due between the two would fill the multiplex past its deadline.
#[test]
fn tables_led_late_hold_up_none_due_sooner() {
	for backlog in [0, 200] {
		// Its own window is what lets the late unit's tables wait.
		let mut schedule = Schedule::<()>::new(ms(500));
		schedule.set_rate(Some(RATE)).unwrap();
		schedule.set_buffer(Pid(3), VIDEO).unwrap();
		schedule.lead(tables(Some(RATE)));
		schedule.push(Unit::new(Pid(1), timing(1_000), unit(1, 1))).unwrap();
		if backlog > 0 {
			schedule.push(Unit::new(Pid(3), timing(300), unit(3, backlog))).unwrap();
		}
		let psi = psi(marked_tables(1, 1), 1);
		schedule.lead(Tables {
			added: vec![Pid(2)],
			..Tables::new(psi, Some(RATE))
		});
		schedule.push(Unit::new(Pid(2), timing(100), unit(2, 1))).unwrap();
		let slots = drain(&mut schedule);
		let sent = slots.iter().find(|(_, pids, _)| pids.contains_key(&Pid(2)));
		assert!(sent.is_some_and(|(index, ..)| *index == 3), "{backlog}: {sent:?}");
	}
}

/// A copy that goes out ahead of one led before it goes out in time for what waits for that one.
#[test]
fn tables_led_ahead_of_others_keep_their_deadline() {
	let mut schedule = Schedule::<()>::new(ms(500));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.set_buffer(Pid(1), VIDEO).unwrap();
	schedule.lead(tables(Some(RATE)));
	schedule.push(Unit::new(Pid(1), timing(50), unit(1, 1))).unwrap();
	while schedule.next(Some(2)).unwrap().is_some() {}
	let next = psi(marked_tables(1, 1), 1);
	schedule.lead(Tables {
		added: vec![Pid(2)],
		..Tables::new(next.clone(), Some(RATE))
	});
	schedule.push(Unit::new(Pid(2), timing(300), unit(2, 1))).unwrap();
	// Fills every slot past that deadline, and is due before the picture the next copy leads.
	schedule.push(Unit::new(Pid(1), timing(325), unit(1, 450))).unwrap();
	schedule.lead(Tables::new(next, Some(RATE)));
	schedule.push(Unit::new(Pid(1), timing(350), unit(1, 1))).unwrap();
	let slots = drain(&mut schedule);
	assert!(
		slots
			.iter()
			.any(|(index, pids, _)| *index <= 12 && pids.contains_key(&Pid(2)))
	);
}

/// Tables that change the multiplex rate alone go out, though the receiver still holds a copy.
#[test]
fn tables_that_change_the_rate_go_out() {
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	schedule.set_rate(Some(RATE)).unwrap();
	let mut copies = 0;
	for (rate, at) in [(RATE, 100), (2 * RATE, 100)] {
		schedule.lead(tables(Some(rate)));
		schedule.push(Unit::new(Pid(1), timing(at), unit(1, 1))).unwrap();
	}
	for (_, pids, _) in drain(&mut schedule) {
		copies += pids.get(&Pid(100)).copied().unwrap_or(0);
	}
	assert_eq!((copies, schedule.rate()), (2, Some(2 * RATE)));
}

/// A copy begun finishes before a backlog due sooner that turns up behind it, so no PAT goes long
/// without its PMT.
#[test]
fn tables_begun_finish_ahead_of_a_backlog() {
	let mut schedule = Schedule::<()>::new(ms(500));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.set_buffer(Pid(1), VIDEO).unwrap();
	schedule.set_buffer(Pid(3), VIDEO).unwrap();
	// More than Bsys takes at once.
	schedule.lead(Tables::new(psi(marked_tables(1, 12), 1), Some(RATE)));
	schedule.push(Unit::new(Pid(1), timing(500), unit(1, 1))).unwrap();
	let first = schedule.next(Some(1)).unwrap().unwrap();
	assert!(!first.packets.is_empty() && first.tables.is_none());
	schedule.push(Unit::new(Pid(3), timing(400), unit(3, 500))).unwrap();
	let mut finished = None;
	while let Some(slot) = schedule.next(None).unwrap() {
		finished = finished.or(slot.tables.map(|_| slot.index));
	}
	// 18.8 ms a packet once Bsys is full.
	assert!(finished.is_some_and(|slot| slot <= 6), "{finished:?}");
}

/// A copy part-way out finishes, whatever version is due behind it.
#[test]
fn tables_begun_finish_before_the_next_version() {
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	schedule.set_rate(Some(RATE)).unwrap();
	let mut laid = Vec::new();
	for (version, media, at) in [(1, 1, 25), (2, 2, 30), (3, 1, 35)] {
		// More than Bsys takes at once.
		schedule.lead(Tables::new(psi(marked_tables(version, 12), 1), Some(RATE)));
		schedule
			.push(Unit::placed(Pid(media.into()), ms(at), ms(at), unit(media, 1)))
			.unwrap();
		if version == 1 {
			laid.extend(table_marks(&schedule.next(Some(3)).unwrap().unwrap()));
			assert!((1..13).contains(&laid.len()), "{laid:?}");
		}
	}
	let mut finished = None;
	while let Some(slot) = schedule.next(None).unwrap() {
		finished = slot.tables.as_ref().map(|_| slot.index).or(finished);
		if slot.units.contains(&Pid(2)) {
			// It waits for the tables that took the place of its own.
			assert_eq!(
				(finished, laid.len() + table_marks(&slot).len()),
				(Some(slot.index), 26)
			);
		}
		laid.extend(table_marks(&slot));
	}
	// The second gave way to the third while the first went out.
	assert_eq!(laid, [[1; 13], [3; 13]].concat());
}

/// A version that goes out in place of one already free to does so at once, though its own unit is
/// placed a slot later.
#[test]
fn tables_in_place_of_others_go_out_as_early() {
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.lead(tables(Some(RATE)));
	schedule.push(Unit::new(Pid(1), timing(50), unit(1, 1))).unwrap();
	while schedule.next(Some(4)).unwrap().is_some() {}
	let version = |version| Tables::new(psi(marked_tables(version, 1), 1), Some(RATE));
	schedule.lead(version(1));
	schedule.push(Unit::new(Pid(2), timing(100), unit(2, 1))).unwrap();
	schedule.lead(version(2));
	schedule.push(Unit::new(Pid(4), timing(500), unit(4, 1))).unwrap();
	schedule
		.push(Unit::placed(Pid(4), ms(110), ms(110), unit(4, 1)))
		.unwrap();
	let slot = schedule.next(None).unwrap().unwrap();
	assert_eq!(
		(slot.index, table_marks(&slot), slot.units),
		(4, vec![2, 2], vec![Pid(2)])
	);
}

/// A PID the tables have left is free again, once those that replace them are out or a new timeline
/// starts.
#[test]
fn a_pid_the_tables_left_is_free() {
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	let on = |pmt: u8| Tables::new(psi([unit(0, 1), unit(pmt, 1)].concat(), 1), None);
	let push =
		|schedule: &mut Schedule, pid: u8, at| schedule.push(Unit::new(Pid(pid.into()), timing(at), unit(pid, 1)));
	schedule.lead(on(100));
	push(&mut schedule, 1, 100).unwrap();
	schedule.lead(on(101));
	push(&mut schedule, 1, 200).unwrap();
	assert!(matches!(push(&mut schedule, 100, 200), Err(Error::Shared(Pid(100)))));
	while schedule.next(Some(8)).unwrap().is_some() {}
	push(&mut schedule, 100, 225).unwrap();
	assert!(matches!(push(&mut schedule, 101, 225), Err(Error::Shared(Pid(101)))));
	schedule.clear();
	push(&mut schedule, 101, 100).unwrap();
	// The PAT's is never anyone else's.
	assert!(matches!(push(&mut schedule, 0, 100), Err(Error::Shared(Pid(0)))));
}

/// The copy that flags a break rides the same PIDs, and a new identity flags its own though its
/// tables read the same.
#[test]
fn a_break_is_its_versions_own() {
	let version = || {
		let psi = Psi::new(marked_tables(1, 1), Pid(1)).unwrap();
		assert!(matches!(psi.with_break(unit(7, 1)), Err(Error::Packets)));
		let psi = Psi::new(marked_tables(1, 1), Pid(1)).unwrap();
		Arc::new(psi.with_break(marked_tables(11, 1)).unwrap())
	};
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	let (first, second) = (version(), version());
	for (psi, at) in [(&first, 100), (&first, 200), (&second, 300), (&second, 400)] {
		schedule.lead(Tables::new(psi.clone(), None));
		schedule.push(Unit::new(Pid(1), timing(at), unit(1, 1))).unwrap();
	}
	let mut breaks = Vec::new();
	while let Some(slot) = schedule.next(None).unwrap() {
		if table_marks(&slot).contains(&11) {
			breaks.push(slot.index);
		}
	}
	assert_eq!(breaks, [3, 9]);
}

/// The rest of an SI copy goes out though its PID passes to a stream whose decoder buffer has no
/// room for it.
#[test]
fn a_forgotten_si_copy_finishes_on_a_pid_media_takes_over() {
	let key = (Pid(0x11), 0x42);
	for rate in [None, Some(RATE)] {
		let mut schedule = Schedule::<()>::new(Duration::ZERO);
		schedule.set_rate(rate).unwrap();
		schedule.set_si(key, Si::once(unit(0x11, 60)), Duration::ZERO).unwrap();
		schedule.push(Unit::new(Pid(1), timing(100), unit(1, 1))).unwrap();
		let first = schedule.next(None).unwrap().unwrap();
		let sent = first.packets.len() / crate::packet::PACKET_SIZE;
		assert!(sent < 60);
		schedule.forget_si(key);
		schedule
			.set_buffer(key.0, Buffer::new(1_000_000).with_decoder(100, ms(100)))
			.unwrap();
		let mut left = 0;
		for _ in 0..100 {
			let Some(slot) = schedule.next(None).unwrap() else {
				break;
			};
			let packets = slot.packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0;
			left += packets.iter().filter(|p| pid(*p) == key.0).count();
		}
		assert!(!schedule.queued(), "{rate:?}: {left} more of {sent}");
	}
}

/// Unpadded, a unit that waits for tables standing behind the grid's repeat goes out with them, as far
/// ahead as its buffer reaches.
#[test]
fn a_repeat_ahead_of_the_tables_a_unit_waits_for_delays_neither() {
	let mut schedule = Schedule::<()>::new(ms(500));
	schedule.set_buffer(Pid(1), VIDEO).unwrap();
	schedule.set_buffer(Pid(2), VIDEO).unwrap();
	schedule.lead(tables(None));
	for at in (100..=700).step_by(25) {
		schedule.push(Unit::new(Pid(1), timing(at), unit(1, 1))).unwrap();
	}
	while schedule.next(Some(4)).unwrap().is_some() {}
	schedule.lead(adding(None, 2));
	schedule.push(Unit::new(Pid(2), timing(125), unit(2, 1))).unwrap();
	let slot = schedule.next(None).unwrap().unwrap();
	assert_eq!((slot.index, slot.units.contains(&Pid(2))), (4, true));
}

/// Tables that flag a break give way only to others that do.
#[test]
fn a_flagged_break_is_never_dropped() {
	for (flags, sent) in [
		([true, false, false], vec![11, 11, 3, 3]),
		([true, false, true], vec![13, 13]),
	] {
		for rate in [None, Some(RATE)] {
			let mut schedule = Schedule::<()>::new(Duration::ZERO);
			schedule.set_rate(rate).unwrap();
			schedule.lead(tables(rate));
			schedule.push(Unit::new(Pid(1), timing(50), unit(1, 1))).unwrap();
			while schedule.next(Some(4)).unwrap().is_some() {}
			for (version, flagged) in (1..).zip(flags) {
				let mut psi = Psi::new(marked_tables(version, 1), Pid(1)).unwrap();
				if flagged {
					psi = psi.with_break(marked_tables(10 + version, 1)).unwrap();
				}
				schedule.lead(Tables::new(Arc::new(psi), rate));
				schedule
					.push(Unit::placed(Pid(1), ms(110), ms(110), unit(1, 1)))
					.unwrap();
			}
			let mut laid = Vec::new();
			while let Some(slot) = schedule.next(None).unwrap() {
				laid.extend(table_marks(&slot));
			}
			assert_eq!(laid, sent, "{rate:?}");
		}
	}
}

/// A version that goes out in place of one due sooner goes out by that one's deadline.
#[test]
fn tables_in_place_of_others_keep_their_deadline() {
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.set_buffer(Pid(3), VIDEO).unwrap();
	schedule.lead(tables(Some(RATE)));
	schedule.push(Unit::new(Pid(1), timing(50), unit(1, 1))).unwrap();
	while schedule.next(Some(4)).unwrap().is_some() {}
	let mut lead = |version, pid: u8, at| {
		schedule.lead(Tables {
			added: vec![Pid(pid.into())],
			..Tables::new(psi(marked_tables(version, 1), 1), Some(RATE))
		});
		schedule
			.push(Unit::new(Pid(pid.into()), timing(at), unit(pid, 1)))
			.unwrap();
	};
	lead(1, 2, 100);
	lead(2, 4, 124);
	// Due between the two, and as much as a slot carries.
	schedule.push(Unit::new(Pid(3), timing(110), unit(3, 39))).unwrap();
	let slot = schedule.next(None).unwrap().unwrap();
	assert_eq!((slot.index, table_marks(&slot)), (4, vec![2, 2]));
	// What waited for either goes out behind it.
	let packets = slot.packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0;
	let pids: Vec<_> = packets.iter().map(|packet| pid(packet).as_u16()).collect();
	assert_eq!(pids[..3], [0, 100, 2]);
	drain(&mut schedule);
}

/// Unpadded, tables stand ahead of a unit that waited for another copy of them, though that copy
/// was led first and so adds nothing where it stands.
#[test]
fn a_copy_led_later_stands_ahead_of_what_waits_for_an_earlier_one() {
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	schedule.lead(tables(None));
	schedule.push(Unit::new(Pid(1), timing(225), unit(1, 1))).unwrap();
	let next = psi(marked_tables(1, 1), 1);
	schedule.lead(Tables {
		added: vec![Pid(2)],
		..Tables::new(next.clone(), None)
	});
	schedule.push(Unit::new(Pid(2), timing(250), unit(2, 1))).unwrap();
	while schedule.next(Some(9)).unwrap().is_some() {}
	schedule.lead(Tables::new(next, None));
	schedule.push(Unit::new(Pid(1), timing(225), unit(1, 1))).unwrap();
	let slot = schedule.next(None).unwrap().unwrap();
	let packets = slot.packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0;
	let pids: Vec<_> = packets.iter().map(|packet| pid(packet).as_u16()).collect();
	assert_eq!((slot.index, pids), (9, vec![0, 100, 2, 1]));
}

/// Versions of an SI table set ahead of queued media all go out, however far apart.
#[test]
fn si_versions_set_ahead_of_media_all_go_out() {
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	let key = (Pid(0x11), 0x42);
	for at in [100, 2_000, 4_000, 6_000] {
		schedule.push(Unit::new(Pid(1), timing(at), unit(1, 1))).unwrap();
		let mut packets = unit(0x11, 1);
		packets[4] = (at / 100) as u8;
		schedule.set_si(key, Si::once(packets), ms(at)).unwrap();
	}
	schedule.push(Unit::new(Pid(1), timing(7_000), unit(1, 1))).unwrap();
	let mut versions = Vec::new();
	while let Some(slot) = schedule.advance(None, true).unwrap() {
		let packets = slot.packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0;
		versions.extend(packets.iter().filter(|p| pid(*p) == key.0).map(|p| p[4]));
	}
	assert_eq!(versions, [1, 20, 40, 60]);
}

/// SI alone starts no grid, so versions set for a stream without media do not pile up, and the last
/// still goes out once media does.
#[test]
fn si_without_media_holds_no_backlog() {
	let mut schedule = Schedule::<()>::new(ms(500));
	let key = (Pid(0x11), 0x42);
	let mut packets = unit(0x11, 1);
	for at in 0..10_000_u32 {
		packets[4..8].copy_from_slice(&at.to_be_bytes());
		let si = Si::new(packets.clone(), ms(500));
		schedule.set_si(key, si, ms(25) * at).unwrap();
	}
	assert!(
		schedule.core.si_following(0x11, 0x42) <= 62,
		"{}",
		schedule.core.si_following(0x11, 0x42)
	);
	schedule.push(Unit::new(Pid(1), timing(250_000), unit(1, 1))).unwrap();
	let slots = drain(&mut schedule);
	assert!(slots.iter().any(|(_, pids, _)| pids.contains_key(&key.0)));
}

/// Tables revised faster than Bsys passes them on go out as the last version due, whatever they
/// lead: units with no deadline to miss end no such export.
#[test]
fn tables_revised_faster_than_they_go_out_hold_no_backlog() {
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	schedule.set_rate(Some(RATE)).unwrap();
	let mut laid = Vec::new();
	for at in 0..5_000_u64 {
		let packets = marked_tables(at as u8, 1);
		schedule.lead(Tables::new(psi(packets, 1), Some(RATE)));
		let place = ms(100 + at);
		schedule.push(Unit::placed(Pid(1), place, place, unit(1, 1))).unwrap();
		// The unit just pushed is the last to ride a slot before its own.
		while let Some(slot) = schedule.next(Some(slot(place))).unwrap() {
			laid.extend(table_marks(&slot));
		}
		let (queued, holds, _) = schedule.core.backlog(0);
		// One part-way out, one waiting, and those of the slots still open.
		assert!(queued <= 60, "{queued} at {at}");
		assert!(holds <= 1, "{holds} at {at}");
	}
	while let Some(slot) = schedule.next(None).unwrap() {
		laid.extend(table_marks(&slot));
	}
	assert_eq!(laid.last(), Some(&(4_999_u64 as u8)));
}

/// SI keeps to the system buffer whatever its PID was held to before, so a copy always goes out and
/// the output ends.
#[test]
fn si_keeps_to_the_system_buffer() {
	let tiny = Buffer::new(1_000_000).with_decoder(100, ms(100));
	for rate in [None, Some(RATE)] {
		let mut schedule = Schedule::<()>::new(Duration::ZERO);
		schedule.set_rate(rate).unwrap();
		schedule.set_buffer(Pid(0x11), tiny).unwrap();
		let si = Si::new(unit(0x11, 1), ms(500));
		schedule.set_si((Pid(0x11), 0x42), si, Duration::ZERO).unwrap();
		schedule.forget(Pid(0x11));
		assert_eq!(schedule.core.buffer(0x11), Some(Buffer::SYSTEM.held()));
		assert!(matches!(schedule.set_buffer(Pid(0x11), tiny), Err(Error::Shared(_))));
		schedule.push(Unit::new(Pid(1), timing(100), unit(1, 1))).unwrap();
		let laid = (0..100).map_while(|_| schedule.next(None).unwrap()).count();
		assert!(laid < 100, "{rate:?}");
	}
}

/// Tables and media never share a PID, whose packets would interrupt one another, and a unit carries
/// nothing but its own.
#[test]
fn tables_and_media_never_share_a_pid() {
	let key = (Pid(0x11), 0x42);
	let si = || Si::new(unit(0x11, 1), ms(500));
	let push = |schedule: &mut Schedule, pid: u8| schedule.push(Unit::new(Pid(pid.into()), timing(100), unit(pid, 1)));
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	schedule.set_si(key, si(), Duration::ZERO).unwrap();
	assert!(matches!(push(&mut schedule, 0x11), Err(Error::Shared(Pid(0x11)))));
	let other = Si::new(unit(0x12, 1), ms(500));
	assert!(matches!(
		schedule.set_si(key, other, Duration::ZERO),
		Err(Error::Packets)
	));
	assert!(matches!(
		schedule.set_si(key, Si::once(Vec::new()), Duration::ZERO),
		Err(Error::Packets)
	));

	// The tables' own PIDs, from the first copy led.
	let on_si = psi([unit(0, 1), unit(0x11, 1)].concat(), 1);
	schedule.lead(Tables::new(on_si, None));
	assert!(matches!(push(&mut schedule, 1), Err(Error::Shared(Pid(0x11)))));
	schedule.lead(tables(None));
	push(&mut schedule, 1).unwrap();
	assert!(matches!(push(&mut schedule, 100), Err(Error::Shared(Pid(100)))));
	let on_pmt = Si::new(unit(100, 1), ms(500));
	assert!(matches!(
		schedule.set_si((Pid(100), 0x42), on_pmt, Duration::ZERO),
		Err(Error::Shared(Pid(100)))
	));

	let on_media = Si::new(unit(1, 1), ms(500));
	assert!(matches!(
		schedule.set_si((Pid(1), 0x42), on_media, Duration::ZERO),
		Err(Error::Shared(Pid(1)))
	));

	let mixed = Unit::new(Pid(1), timing(200), [unit(0, 1), unit(1, 1)].concat());
	assert!(matches!(schedule.push(mixed), Err(Error::Packets)));
}

/// The pointer byte goes just before placement, so it cannot cost a section another packet.
#[test]
fn placed_first_byte_accounts_for_the_section_pointer() {
	for prefix in [0, 1] {
		let mut schedule = Schedule::<()>::new(Duration::from_millis(500));
		schedule.set_rate(Some(1_600_000)).unwrap();
		let mut packet = unit(7, 1);
		packet[1] |= 0x40;
		// A packet starts 69 ms past the media's zero on this rate's lattice; each byte takes 5 us.
		let place = schedule.origin + ms(69) + Duration::from_micros((4 + prefix as u64) * 5);
		schedule
			.push(
				Unit::placed(Pid(7), place, place, packet)
					.with_prefix(prefix)
					.with_keyframe(true),
			)
			.unwrap();
		let wire = wire(&mut schedule, &unit(8, 1));
		let (start, _) = wire.iter().find(|(_, packet)| pid(packet) == Pid(7)).unwrap();
		let first = start * 1_000_000_000.0 + (4 + prefix) as f64 * 5_000.0;
		assert!(
			(first - place.as_nanos() as f64).abs() < 0.5,
			"prefix {prefix}: first byte at {first} ns, expected {place:?}"
		);
	}
}

/// The peak fills in bytes of a transport buffer fed by `pids` on the wire at `rate` and
/// drained at `rx` b/s, and of the main buffer it passes their bytes on into, drained at
/// `out` b/s whenever it holds one. Each packet arrives over its time on the wire, and a
/// byte leaves the transport buffer once those ahead of it have, never before it arrives.
fn peaks(wire: &[(f64, Vec<u8>)], rate: u64, pids: &[u16], rx: f64, out: f64) -> (f64, f64) {
	let duration = 1504.0 / rate as f64;
	let (mut leave, mut empty) = (f64::MIN, f64::MIN);
	let (mut tb, mut main) = (0.0f64, 0.0f64);
	for (start, _) in wire.iter().filter(|(_, packet)| pids.contains(&pid(packet).0)) {
		let free = leave.max(*start);
		leave = (start + duration).max(free + 1504.0 / rx);
		tb = tb.max((leave - start - duration) * rx / 8.0);
		// The main buffer takes the bytes faster than it drains, so it peaks as the last leaves.
		empty = empty.max(free) + 1504.0 / out;
		main = main.max((empty - leave) * out / 8.0);
	}
	(tb, main)
}

/// TBsys and Bsys peaks in bytes: PIDs 0-3 and the PMT on PID 100, at Rxsys and Rsys.
fn system_peaks(wire: &[(f64, Vec<u8>)], rate: u64) -> (f64, f64) {
	peaks(wire, rate, &[0, 1, 2, 3, 100], 1_000_000.0, system_rate(rate) as f64)
}

/// Distinct tune-in tables keep their copies, in the order they were muxed, and still fit
/// TBsys and Bsys, which the PAT and PMT share.
#[test]
fn system_packets_are_paced_with_media_admission() {
	for pids in [3u8, 4, 8] {
		for count in [10, 100] {
			for rate in [25_000_000, 50_000_000, 100_000_000] {
				let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
				schedule.set_rate(Some(rate)).unwrap();
				schedule.set_clock(Pid(0x11));
				for pid in 0x11..=0x10 + pids {
					schedule.set_buffer(Pid(u16::from(pid)), VIDEO).unwrap();
					schedule.lead(Tables::new(psi(marked_tables(pid, 1), 0x11), Some(rate)));
					schedule
						.push(Unit::new(Pid(u16::from(pid)), timing(1_000), unit(pid, count)).with_keyframe(true))
						.unwrap();
				}
				let wire = wire(&mut schedule, &unit(0x11, 1));
				let (tbsys, bsys) = system_peaks(&wire, rate);
				let at = format!("{pids} PIDs x {count} packets at {rate}");
				assert!(tbsys <= 512.001, "{at}: TBsys peak {tbsys:.0} B");
				assert!(bsys <= 1536.001, "{at}: Bsys peak {bsys:.0} B");
				for table in [0, 100] {
					let copies: Vec<u8> = wire
						.iter()
						.filter(|(_, packet)| pid(packet) == Pid(table))
						.map(|(_, packet)| packet[4])
						.collect();
					assert_eq!(copies, (0x11..=0x10 + pids).collect::<Vec<_>>(), "{at}: PID {table}");
				}
			}
		}
	}
}

/// Sections on a reserved system PID share TBsys and Bsys with the PAT and PMT.
#[test]
fn reserved_system_pids_share_tbsys_with_the_tables() {
	let rate = 25_000_000;
	let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
	schedule.set_rate(Some(rate)).unwrap();
	schedule.set_clock(Pid(7));
	schedule.set_buffer(Pid(7), VIDEO).unwrap();
	schedule.set_buffer(Pid(1), Buffer::SYSTEM).unwrap();
	// A CAT beside three versions of the tables: eleven packets, more than Bsys holds.
	for (mark, count) in [(1, 2), (2, 1), (3, 1)] {
		schedule.lead(Tables::new(psi(marked_tables(mark, count), 7), Some(rate)));
		schedule.push(Unit::new(Pid(7), timing(1_000), unit(7, 1))).unwrap();
	}
	schedule.push(Unit::new(Pid(1), timing(1_000), unit(1, 3))).unwrap();
	let wire = wire(&mut schedule, &unit(7, 1));
	let (tbsys, bsys) = system_peaks(&wire, rate);
	assert!(tbsys <= 512.001, "TBsys peak {tbsys:.0} B");
	assert!(bsys <= 1536.001, "Bsys peak {bsys:.0} B");
	let system: Vec<u16> = wire
		.iter()
		.map(|(_, packet)| pid(packet).0)
		.filter(|&pid| pid != 0x1fff && pid != 7)
		.collect();
	assert_eq!(system.iter().filter(|&&pid| pid == 1).count(), 3);
	let tables: Vec<u16> = system.into_iter().filter(|&pid| pid != 1).collect();
	assert_eq!(tables, [0, 100, 100, 0, 100, 0, 100]);
}

/// A run of tables that TBsys alone would pass in one slot overflows Bsys, which drains
/// at only 80 kb/s at 25 Mb/s, so it spreads over several slots, every copy kept in order.
#[test]
fn a_burst_that_fits_tbsys_is_spread_for_bsys() {
	let rate = 25_000_000;
	let mut schedule = Schedule::<()>::new(Duration::from_millis(500));
	schedule.set_rate(Some(rate)).unwrap();
	schedule.set_clock(Pid(7));
	schedule.set_buffer(Pid(7), VIDEO).unwrap();
	for copy in 0..8 {
		schedule.lead(Tables::new(psi(marked_tables(copy, 1), 7), Some(rate)));
		schedule.push(Unit::new(Pid(7), timing(1_000), unit(7, 1))).unwrap();
	}
	let wire = wire(&mut schedule, &unit(7, 1));
	let (tbsys, bsys) = system_peaks(&wire, rate);
	assert!(tbsys <= 512.001, "TBsys peak {tbsys:.0} B");
	assert!(bsys <= 1536.001, "Bsys peak {bsys:.0} B");
	let tables: Vec<(f64, u8)> = wire
		.iter()
		.filter(|(_, packet)| [0, 100].contains(&pid(packet).0))
		.map(|(at, packet)| (*at, packet[4]))
		.collect();
	let copies: Vec<u8> = tables.iter().map(|&(_, copy)| copy).collect();
	assert_eq!(copies, (0..8).flat_map(|copy| [copy, copy]).collect::<Vec<_>>());
	// The sixteen packets take 24 ms through TBsys; Bsys needs 1,472 B drained at 10 kB/s.
	let span = tables.last().unwrap().0 - tables[0].0;
	assert!(span > 0.140, "the run spans {span:.3} s");
}

/// Bsys keeps the bytes it holds when the multiplex rate falls and Rsys with it, so tables
/// still to go wait for the slower drain rather than overflow it, and a table still reaching
/// Bsys as the rate falls already fits at the slower drain. The rate falls after each slot
/// in turn, between rates whose packet lattices start the next slot up to a packet early.
#[test]
fn bsys_keeps_its_bytes_across_a_rate_fall() {
	let mut null = unit(0, 1);
	(null[1], null[2]) = (0x1f, 0xff);
	for (from, to) in [
		(100_000_000, 25_000_000),
		(95_250_000, 25_000_000),
		(95_250_000, 2_000_000),
		(60_500_000, 50_000_000),
	] {
		bsys_across_falls(&null, from, to);
	}
}

fn bsys_across_falls(null: &[u8], from: u64, to: u64) {
	let mut full = false;
	for fall in 0.. {
		let mut schedule = Schedule::<()>::new(Duration::from_millis(500));
		schedule.set_rate(Some(from)).unwrap();
		schedule.set_clock(Pid(7));
		schedule.set_buffer(Pid(7), VIDEO).unwrap();
		// A CAT, which rides them as the tables do and carries no rate of its own.
		schedule.set_buffer(Pid(1), Buffer::SYSTEM).unwrap();
		for _ in 0..12 {
			schedule
				.push(Unit::placed(Pid(1), ms(500), ms(500), unit(1, 2)))
				.unwrap();
		}
		schedule.push(Unit::new(Pid(7), timing(1_000), unit(7, 1))).unwrap();
		// Bsys in bytes at `at`, as each system packet's last byte reaches it. Each slot's
		// Rsys drains it from the slot's start, where the receiver reads the new rate off
		// the PCR.
		let (mut leave, mut at, mut level, mut drain, mut peak) = (f64::MIN, f64::MIN, 0.0f64, 0.0f64, 0.0f64);
		let mut slots = 0;
		while let Some(mut slot) = schedule.next(None).unwrap() {
			let rate = schedule.rate().unwrap();
			let rsys = system_rate(rate) as f64;
			let begin = packet_start(slot.pcr, rate as f64);
			if at < begin {
				level = (level - (begin - at) * drain / 8.0).max(0.0);
			} else {
				level += (at - begin) * (drain - rsys) / 8.0;
				peak = peak.max(level);
			}
			(at, drain) = (at.max(begin), rsys);
			for (position, packet) in slot
				.layout(packet(&unit(7, 1)), packet(null))
				.0
				.chunks(crate::packet::PACKET_SIZE)
				.enumerate()
			{
				if pid(packet) != Pid(1) {
					continue;
				}
				let start = begin + position as f64 * 1504.0 / rate as f64;
				let free = leave.max(start);
				leave = (start + 1504.0 / rate as f64).max(free + 1504.0 / 1_000_000.0);
				level = (level - (free - at).max(0.0) * rsys / 8.0).max(0.0);
				level += 188.0 - (leave - free) * rsys / 8.0;
				peak = peak.max(level);
				at = leave;
			}
			if slots == fall {
				full |= level > 1_000.0;
				schedule.set_rate(Some(to)).unwrap();
			}
			slots += 1;
		}
		assert!(
			peak <= 1536.001,
			"{from} to {to} b/s after slot {fall}: Bsys peak {peak:.2} B"
		);
		if fall >= slots {
			break;
		}
	}
	assert!(full, "Bsys never held 1,000 B at a fall from {from} b/s");
}

/// A clock on the PMT's PID rides TBsys and goes on into Bsys, so the tables leave room in
/// both for every slot's clock packet.
#[test]
fn a_clock_on_the_pmt_pid_counts_in_tbsys_and_bsys() {
	let rate = 100_000_000;
	let mut schedule = Schedule::<()>::new(Duration::from_millis(500));
	schedule.set_rate(Some(rate)).unwrap();
	schedule.set_clock(Pid(100));
	schedule.set_buffer(Pid(7), VIDEO).unwrap();
	for copy in 0..12 {
		schedule.lead(Tables::new(psi(marked_tables(copy, 1), 100), Some(rate)));
		schedule.push(Unit::new(Pid(7), timing(1_000), unit(7, 1))).unwrap();
	}
	let wire = wire(&mut schedule, &unit(100, 1));
	let (tbsys, bsys) = system_peaks(&wire, rate);
	assert!(tbsys <= 512.001, "TBsys peak {tbsys:.0} B");
	assert!(bsys <= 1536.001, "Bsys peak {bsys:.0} B");
}

/// A changed table never overtakes the one muxed ahead of it on another PID's unit, even
/// ahead of a unit due first, so a changed PMT version follows the one it replaces.
#[test]
fn a_changed_pmt_follows_the_version_it_replaces() {
	let rate = 25_000_000;
	let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
	schedule.set_rate(Some(rate)).unwrap();
	schedule.set_clock(Pid(7));
	for pid in [7, 8] {
		schedule.set_buffer(Pid(pid), VIDEO).unwrap();
	}
	for (pid, version, by) in [(8, 1, 1_100), (7, 2, 1_050)] {
		schedule.lead(Tables::new(psi(marked_tables(version, 1), 7), Some(rate)));
		schedule
			.push(Unit::new(Pid(pid.into()), timing(by), unit(pid, 4)).with_keyframe(true))
			.unwrap();
	}
	let wire = wire(&mut schedule, &unit(7, 1));
	let versions: Vec<(u16, u8)> = wire
		.iter()
		.filter(|(_, packet)| [0, 100].contains(&pid(packet).0))
		.map(|(_, packet)| (pid(packet).0, packet[4]))
		.collect();
	assert_eq!(versions, [(0, 1), (100, 1), (0, 2), (100, 2)]);
}

/// The same tables muxed ahead of a unit released later hold back no unit due sooner: an
/// audio frame's copy waits for its frame, while a keyframe's goes ahead with the keyframe.
#[test]
fn a_copy_of_the_same_tables_holds_back_no_unit_due_sooner() {
	let rate = 25_000_000;
	let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
	schedule.set_rate(Some(rate)).unwrap();
	for pid in [7, 8] {
		schedule.set_buffer(Pid(pid), VIDEO).unwrap();
	}
	for (pid, by) in [(8, 1_100), (7, 1_050)] {
		schedule.lead(Tables::new(psi(marked_tables(1, 1), 9), Some(rate)));
		schedule
			.push(Unit::new(Pid(pid.into()), timing(by), unit(pid, 4)).with_keyframe(true))
			.unwrap();
	}
	let order: Vec<u16> = wire(&mut schedule, &unit(9, 1))
		.iter()
		.map(|(_, packet)| pid(packet).0)
		.filter(|&pid| pid != 9 && pid != 0x1fff)
		.collect();
	assert_eq!(order, [0, 100, 7, 7, 7, 7, 0, 100, 8, 8, 8, 8]);
}

/// Copies of a PMT spanning four packets never interleave, so a receiver reassembles each
/// section whole: a unit due sooner, queued while another's copies are going out at Bsys's
/// rate, sends its own once they have gone.
#[test]
fn copies_of_a_multi_packet_table_never_interleave() {
	let rate = 25_000_000;
	let mut schedule = Schedule::<()>::new(Duration::from_secs(1));
	schedule.set_rate(Some(rate)).unwrap();
	for pid in [7, 8] {
		schedule.set_buffer(Pid(pid), VIDEO).unwrap();
	}
	// Three versions, fifteen packets, more than Bsys holds, so they go out over several slots.
	let lead = |schedule: &mut Schedule, pid: u8, by: u64, first: u8| {
		for version in first..first + 3 {
			let mut packets = marked_tables(version, 4);
			for (part, packet) in packets.chunks_mut(crate::packet::PACKET_SIZE).enumerate() {
				packet[5] = part as u8;
			}
			schedule.lead(Tables::new(psi(packets, 9), Some(rate)));
			schedule
				.push(Unit::new(Pid(pid.into()), timing(by), unit(pid, 4)))
				.unwrap();
		}
	};
	lead(&mut schedule, 8, 2_000, 0);
	let mut null = unit(0, 1);
	(null[1], null[2]) = (0x1f, 0xff);
	let (mut parts, mut queued) = (Vec::new(), false);
	while let Some(mut slot) = schedule.next(None).unwrap() {
		let laid = slot.layout(packet(&unit(9, 1)), packet(&null)).0;
		parts.extend(
			laid.chunks(crate::packet::PACKET_SIZE)
				.filter(|packet| pid(packet).0 == 0 || pid(packet) == Pid(100))
				.map(|packet| (packet[4], packet[5])),
		);
		if !queued && !parts.is_empty() {
			lead(&mut schedule, 7, 1_950, 3);
			queued = true;
		}
	}
	assert!(queued);
	// The grid may repeat a version in between, whole too.
	assert!(
		parts.len() >= 30 && parts.is_sorted_by_key(|&(version, _)| version),
		"{parts:?}"
	);
	for copy in parts.chunks(5) {
		assert_eq!(copy, [0, 1, 2, 3, 4].map(|part| (copy[0].0, part)), "{parts:?}");
	}
}

/// Where Bsys cannot pass a unit's tables before it is due, the export fails rather than
/// send it late or drop a table.
#[test]
fn tables_bsys_cannot_pass_in_time_fail_the_export() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(100));
	schedule.set_rate(Some(25_000_000)).unwrap();
	schedule.set_clock(Pid(7));
	schedule.set_buffer(Pid(7), VIDEO).unwrap();
	schedule.lead(Tables::new(
		psi([unit(0, 8), unit(100, 8)].concat(), 7),
		Some(25_000_000),
	));
	schedule
		.push(Unit::new(Pid(7), timing(1_000), unit(7, 1)).with_keyframe(true))
		.unwrap();
	let failed = loop {
		match schedule.next(None) {
			Ok(Some(_)) => continue,
			Ok(None) => break None,
			Err(err) => break Some(err.to_string()),
		}
	};
	assert!(
		failed
			.as_deref()
			.is_some_and(|err| err.contains("missed a decode deadline")),
		"{failed:?}"
	);
}

/// A teletext burst at a high multiplex rate keeps within its 480-byte transport buffer,
/// measured as the receiver sees it: each packet arriving over its time on the wire.
#[test]
fn teletext_keeps_within_its_smaller_transport_buffer() {
	let rate = 50_000_000;
	let teletext = Buffer::new(6_750_000).with_transport(480);
	let mut schedule = Schedule::<()>::new(Duration::from_millis(100));
	schedule.set_rate(Some(rate)).unwrap();
	schedule.set_clock(Pid(7));
	schedule.set_buffer(Pid(7), VIDEO).unwrap();
	schedule.set_buffer(Pid(9), teletext).unwrap();
	schedule.push(Unit::new(Pid(9), timing(1_000), unit(9, 40))).unwrap();
	let wire = 1504.0 / rate as f64;
	let drain = 1504.0 / teletext.rate as f64;
	let (mut leave, mut peak, mut sent) = (f64::MIN, 0.0f64, 0);
	while let Some(mut slot) = schedule.next(None).unwrap() {
		for (position, packet) in slot
			.layout(packet(&unit(7, 1)), packet(&[0xff; 188]))
			.0
			.chunks(188)
			.enumerate()
		{
			if pid(packet) != Pid(9) {
				continue;
			}
			let start = packet_start(slot.pcr, 1504.0 / wire) + position as f64 * wire;
			leave = (start + wire).max(leave.max(start) + drain);
			peak = peak.max((leave - start - wire) * teletext.rate as f64 / 8.0);
			sent += 1;
		}
	}
	assert_eq!(sent, 40);
	assert!(peak <= 480.5, "teletext transport buffer holds {peak:.1} bytes");
}

/// A PID with more than a second's backlog at its Rx still lets its transport buffer
/// empty once a second, as the receiver sees it, including when the slots' mandatory
/// clock packets ride the same PID.
#[test]
fn a_busy_transport_buffer_empties_every_second() {
	let rate = 10_000_000;
	for (rx, count, clock) in [(1_000_000, 2_000, 7), (150_000, 150, 9), (120_000, 150, 9)] {
		let slow = Buffer::new(rx).with_decoder(1_000_000, Duration::from_secs(4));
		let mut schedule = Schedule::<()>::new(Duration::from_secs(4));
		schedule.set_rate(Some(rate)).unwrap();
		schedule.set_clock(Pid(clock));
		schedule.set_buffer(Pid(7), VIDEO).unwrap();
		schedule.set_buffer(Pid(9), slow).unwrap();
		// More than a second of packets at the PID's Rx.
		schedule.push(Unit::new(Pid(9), timing(5_000), unit(9, count))).unwrap();
		let wire = 1504.0 / rate as f64;
		let drain = 1504.0 / rx as f64;
		let (mut leave, mut since, mut longest, mut sent) = (f64::MIN, 0.0, 0.0f64, 0);
		while let Some(mut slot) = schedule.next(None).unwrap() {
			let laid = slot.layout(packet(&unit(clock as u8, 1)), packet(&[0xff; 188])).0;
			for (position, packet) in laid.chunks(188).enumerate() {
				if pid(packet) != Pid(9) {
					continue;
				}
				let start = packet_start(slot.pcr, 1504.0 / wire) + position as f64 * wire;
				if leave <= start {
					since = start;
				}
				leave = (start + wire).max(leave.max(start) + drain);
				longest = longest.max(leave - since);
				sent += 1;
			}
		}
		assert!(sent >= count, "{rx}: sent {sent}");
		assert!(
			longest <= 1.0,
			"{rx}: the transport buffer stayed busy for {longest:.4} s"
		);
	}
}

/// A unit goes out a window ahead of its due slot, as soon as it is released.
#[test]
fn a_unit_goes_out_as_soon_as_it_is_released() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(100));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.set_buffer(Pid(1), VIDEO).unwrap();
	schedule
		.push(Unit::new(Pid(1), timing(1_000), unit(1, 3)).with_keyframe(true))
		.unwrap();
	let slots = drain(&mut schedule);
	assert_eq!(slots[0].0, 36, "a window ahead of its due slot");
	assert_eq!(slots[0].1[&Pid(1)], 3);
	assert_eq!(slots[0].2, 36, "padded to the rate");
	let clock: Vec<u128> = slots.iter().map(|slot| slot.0).collect();
	assert_eq!(clock, [36, 37, 38, 39, 40], "the clock runs on to its decode time");
}

/// However long the window, a unit goes out no further ahead of its due slot than its
/// decoder buffer reaches.
#[test]
fn a_unit_goes_out_no_further_ahead_than_its_buffer_reaches() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(500));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule
		.set_buffer(
			Pid(1),
			Buffer {
				reach: Duration::from_millis(100),
				..VIDEO
			},
		)
		.unwrap();
	schedule
		.push(Unit::new(Pid(1), timing(1_000), unit(1, 3)).with_keyframe(true))
		.unwrap();
	assert_eq!(
		drain(&mut schedule)[0].0,
		36,
		"the buffer's reach ahead of its due slot"
	);
}

/// A burst bigger than a slot fills the slots from its release on.
#[test]
fn a_burst_fills_the_slots_from_its_release() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(100));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.set_buffer(Pid(1), VIDEO).unwrap();
	schedule
		.push(Unit::new(Pid(1), timing(1_000), unit(1, 100)).with_keyframe(true))
		.unwrap();
	let sent: Vec<_> = drain(&mut schedule)
		.into_iter()
		.map(|(index, per_pid, _)| (index, per_pid.get(&Pid(1)).copied().unwrap_or(0)))
		.collect();
	assert_eq!(sent, [(36, 39), (37, 39), (38, 22), (39, 0), (40, 0)]);
}

/// A burst the window cannot carry by its due slot fails the export, naming the delay that
/// sends it as far ahead as its decoder buffer holds. Once the buffer rather than the
/// window stops it, only a faster multiplex helps.
#[test]
fn a_burst_too_big_for_the_window_fails() {
	for (window, reach, fix) in [
		(50, 1_000, "raise the delay to 1s"),
		(1_000, 50, "raise the multiplex rate"),
	] {
		let mut schedule = Schedule::<()>::new(Duration::from_millis(window));
		schedule.set_rate(Some(RATE)).unwrap();
		schedule
			.set_buffer(
				Pid(1),
				Buffer {
					reach: Duration::from_millis(reach),
					..VIDEO
				},
			)
			.unwrap();
		// Padding with room to spare before the burst is no part of its deficit.
		schedule
			.push(Unit::new(Pid(1), timing(950), unit(1, 10)).with_keyframe(true))
			.unwrap();
		schedule
			.push(Unit::new(Pid(1), timing(1_000), unit(1, 200)).with_keyframe(true))
			.unwrap();
		schedule.push(Unit::new(Pid(1), timing(2_000), unit(1, 10))).unwrap();
		let err = std::iter::from_fn(|| schedule.next(None).transpose()).find_map(Result::err);
		let err = err.expect("a burst past the window must fail the export").to_string();
		assert!(err.contains(fix), "window {window} ms, reach {reach} ms: {err}");
		// Three full 40-packet slots each send 39 media packets. The 83 left over 75 ms
		// add 1,664,427 b/s to the grid; the unreleased future unit adds nothing.
		assert!(err.contains("estimated needed rate 4070827 b/s"), "{err}");
	}
}

/// Once every source has ended, a unit the window cannot carry by its due slot is the
/// tail going out late, not a failure.
#[test]
fn a_burst_too_big_for_the_window_goes_out_late_at_the_end() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(50));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.set_buffer(Pid(1), VIDEO).unwrap();
	schedule
		.push(Unit::new(Pid(1), timing(1_000), unit(1, 200)).with_keyframe(true))
		.unwrap();
	schedule.set_ended(true);
	let sent: usize = drain(&mut schedule)
		.into_iter()
		.map(|(_, per_pid, _)| per_pid.get(&Pid(1)).copied().unwrap_or(0))
		.sum();
	assert_eq!(sent, 200, "the whole unit goes out");
}

/// A unit bigger than its decoder buffer fails even once every source has ended: an ended
/// source relaxes deadlines, not buffer sizes.
#[test]
fn an_oversized_last_unit_fails_after_the_end() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(100));
	schedule.set_rate(Some(RATE)).unwrap();
	// Room for ten packets.
	let small = Buffer::new(100_000_000).with_decoder(10 * PAYLOAD, REACH);
	schedule.set_buffer(Pid(1), small).unwrap();
	schedule.set_ended(true);
	let error = schedule
		.push(Unit::new(Pid(1), timing(1_000), unit(1, 11)).with_keyframe(true))
		.unwrap_err();
	assert!(error.to_string().contains("decoder buffer"), "{error}");
}

/// Below the PID's Rx, a packet's last byte arrives only at the end of its position on the
/// wire, so a unit still arriving at its decode time misses its deadline.
#[test]
fn a_packet_still_on_the_wire_at_decode_misses_its_deadline() {
	// Four positions a slot, each 6.25 ms on the wire.
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	schedule.set_rate(Some(4 * PACKET)).unwrap();
	schedule.set_buffer(Pid(1), VIDEO).unwrap();
	// Slot 40 carries three packets; the fourth starts at 1,006.25 ms in slot 41 and
	// arrives whole at 1,012.5 ms, after the unit decodes.
	schedule
		.push(Unit::new(Pid(1), timing(1_010), unit(1, 4)).with_keyframe(true))
		.unwrap();
	let error = std::iter::from_fn(|| schedule.next(None).transpose()).find_map(Result::err);
	assert!(error.is_some(), "the last byte arrives after the decode time");
}

/// The unit due first goes first, whatever order the PIDs were pushed in.
#[test]
fn the_earliest_deadline_goes_first() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(100));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.set_buffer(Pid(1), VIDEO).unwrap();
	schedule.set_buffer(Pid(2), VIDEO).unwrap();
	schedule
		.push(Unit::new(Pid(1), timing(1_100), unit(1, 39)).with_keyframe(true))
		.unwrap();
	schedule.push(Unit::new(Pid(2), timing(1_000), unit(2, 39))).unwrap();
	let sent: Vec<_> = drain(&mut schedule)
		.into_iter()
		.filter(|(_, per_pid, _)| !per_pid.is_empty())
		.map(|(index, per_pid, _)| (index, per_pid.get(&Pid(1)).copied(), per_pid.get(&Pid(2)).copied()))
		.collect();
	assert_eq!(sent, [(36, None, Some(39)), (40, Some(39), None)]);
}

/// A PID takes no more packets in a slot than its transport buffer passes on, so a
/// backlog of small audio units spreads out rather than going out in bulk.
#[test]
fn a_pid_takes_what_its_transport_buffer_passes_on() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(100));
	schedule.set_rate(Some(RATE)).unwrap();
	// 2 Mb/s: 33.2 packets a slot.
	let audio = Buffer::new(2_000_000).with_decoder(100_000, REACH);
	schedule.set_buffer(Pid(1), audio).unwrap();
	for at in 0..20 {
		schedule
			.push(Unit::new(Pid(1), timing(1_000 + at), unit(1, 4)))
			.unwrap();
	}
	assert_eq!(checked_transport(&mut schedule, 9), 80);
}

/// The PCR opening every slot rides its PID's transport buffer too, in a clock packet or
/// one of the PID's own.
#[test]
fn the_clock_packet_counts_against_its_pid() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(100));
	schedule.set_rate(Some(RATE)).unwrap();
	// 2 Mb/s: 33.2 packets a slot, the clock packet among them.
	let audio = Buffer::new(2_000_000).with_decoder(100_000, REACH);
	schedule.set_buffer(Pid(1), audio).unwrap();
	schedule.set_clock(Pid(1));
	for at in 0..20 {
		schedule
			.push(Unit::new(Pid(1), timing(1_000 + at), unit(1, 4)))
			.unwrap();
	}
	assert_eq!(checked_transport(&mut schedule, 1), 80);
}

/// Video whose payload fills its level's leak keeps up: its transport buffer drains whole
/// packets at Rx, the clock packet among them, while MB passes only payload on at Rbx
/// (moq-dev/moq#5362). Charging whole packets, or the clock packet, to Rbx falls behind.
#[test]
fn video_keeps_up_with_its_full_leak() {
	// Level 4.0 without an HRD: Rx 1.2 x 24 Mb/s, Rbx 24 Mb/s, BSmux + BSoh 16,000 bytes.
	const RX: f64 = 28_800_000.0;
	const RBX: f64 = 24_000_000.0;
	let video = Buffer {
		rate: RX as u64,
		leak: Some(RBX as u64),
		size: Some(3_750_000),
		transport: 512,
		reach: REACH,
	};
	let rate = 26_000_000;
	let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
	schedule.set_rate(Some(rate)).unwrap();
	schedule.set_buffer(Pid(1), video).unwrap();
	schedule.set_clock(Pid(1));
	// 20 s of 40 ms frames, each 652 packets of payload: 23.99 Mb/s.
	for frame in 0..500 {
		schedule
			.push(Unit::new(Pid(1), timing(1_000 + 40 * frame), unit(1, 652)).with_keyframe(frame % 25 == 0))
			.unwrap();
	}
	let mut null = unit(0, 1);
	(null[1], null[2]) = (0x1f, 0xff);
	let (mut tb, mut mb, mut previous, mut sent) = (0.0f64, 0.0f64, None::<f64>, 0);
	while let Some(mut slot) = schedule.next(None).unwrap() {
		let mut clock = unit(1, 1);
		(clock[3], clock[4]) = (0x20, 183);
		for (position, packet) in slot.layout(packet(&clock), packet(&null)).0.chunks(188).enumerate() {
			let at = packet_start(slot.pcr, rate as f64) + position as f64 * 1504.0 / rate as f64;
			if let Some(previous) = previous {
				tb = (tb - (at - previous) * RX / 8.0).max(0.0);
				mb = (mb - (at - previous) * RBX / 8.0).max(0.0);
			}
			previous = Some(at);
			if pid(packet) == Pid(1) {
				tb += 188.0;
				mb += elementary(packet).len() as f64;
				sent += payload(packet).len();
			}
			assert!(tb <= 512.001, "TB holds {tb} bytes at {at}");
			assert!(mb <= 16_000.0, "MB holds {mb} bytes at {at}");
		}
	}
	assert_eq!(sent, 500 * 652 * PAYLOAD, "every frame goes out");
}

/// Audio due before the video takes a position or a few between video packets, and MB
/// holds enough payload ahead of the leak that the leak runs on through them: video with
/// frames queued passes on its whole Rbx. With only a transport buffer's worth ahead, the
/// leak idles after the audio's packets and video falls about 1 % below it.
#[test]
fn audio_between_video_packets_leaves_the_leak_running() {
	const RBX: u64 = 24_000_000;
	let video = Buffer {
		rate: 28_800_000,
		leak: Some(RBX),
		size: Some(3_750_000),
		transport: 512,
		reach: Duration::from_secs(2),
	};
	let audio = Buffer::new(2_000_000).with_decoder(3_584, Duration::from_secs(2));
	let rate = 26_000_000;
	let mut schedule = Schedule::<()>::new(Duration::from_secs(2));
	schedule.set_rate(Some(rate)).unwrap();
	schedule.set_buffer(Pid(7), video).unwrap();
	schedule.set_buffer(Pid(8), audio).unwrap();
	schedule.set_buffer(Pid(9), audio).unwrap();
	schedule.set_clock(Pid(7));
	// Two seconds of video due from 2 s on, so it is queued from the first slot, and audio
	// due within the first second: MP2's 24 ms frames and AC-3's 32 ms, four packets each.
	let mut units: Vec<(u64, u8, usize)> = (0..50).map(|frame| (2_000 + 40 * frame, 7, 652)).collect();
	units.extend((0..40).map(|frame| (24 * frame, 8, 4)));
	units.extend((0..30).map(|frame| (32 * frame, 9, 4)));
	units.sort();
	for (ms, pid, packets) in units {
		schedule
			.push(Unit::new(Pid(pid.into()), timing(ms), unit(pid, packets)))
			.unwrap();
	}
	let mut video = 0;
	for _ in 0..40 {
		let slot = schedule.next(None).unwrap().unwrap();
		video += slot.packets.chunks(188).filter(|packet| pid(packet) == Pid(7)).count();
	}
	// A second of the leak is 16,304 packets of payload.
	assert!(video >= 16_290, "{video} video packets in a second");
}

/// Unpadded, a video PID's slot carries the lesser of Rx in whole packets and Rbx in
/// payload, fractions carried from slot to slot, and the clock packet counts against Rx
/// alone.
#[test]
fn unpadded_video_takes_the_lesser_of_rx_and_rbx() {
	let second = |buffer: Buffer| {
		(0..40)
			.map(|index| engine::per_slot(index, true, buffer.rate, buffer.leak))
			.sum::<u64>()
	};
	// Rbx binds: 24 Mb/s of 184-byte payloads, 16,304.3 a second.
	let leak = Buffer {
		rate: 28_800_000,
		leak: Some(24_000_000),
		size: None,
		transport: 512,
		reach: Duration::ZERO,
	};
	assert_eq!(second(leak), 16_304);
	// Rx binds: 20 Mb/s of 188-byte packets, 13,297.9 a second, less 40 clock packets.
	let transport = Buffer {
		rate: 20_000_000,
		..leak
	};
	assert_eq!(second(transport), 13_297 - 40);
}

/// A PID whose transport buffer passes on a single packet a slot still carries one of its
/// own beside the clock packet, so its units finish on time and the stream ends.
#[test]
fn a_one_packet_pid_still_progresses_beside_the_clock() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(500));
	schedule.set_rate(Some(RATE)).unwrap();
	// 76.8 kb/s: one packet a slot.
	let slow = Buffer::new(76_800).with_decoder(100_000, REACH);
	schedule.set_buffer(Pid(1), slow).unwrap();
	schedule.set_clock(Pid(1));
	schedule
		.push(Unit::new(Pid(1), timing(1_000), unit(1, 4)).with_keyframe(true))
		.unwrap();
	schedule.push(Unit::new(Pid(1), timing(1_400), unit(1, 4))).unwrap();
	assert_eq!(checked_transport(&mut schedule, 1), 8, "both units go out");
	assert!(schedule.is_empty(), "and the stream ends");
}

#[test]
fn an_overloaded_clock_pid_fails_instead_of_overflowing_its_transport_buffer() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(100));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.set_clock(Pid(1));
	schedule
		.set_buffer(Pid(1), Buffer::new(76_800).with_decoder(100_000, REACH))
		.unwrap();
	// 76.8 kb/s passes on five packets in the window, the slots' PCRs among them.
	schedule.push(Unit::new(Pid(1), timing(1_000), unit(1, 6))).unwrap();
	schedule.push(Unit::new(Pid(1), timing(1_200), unit(1, 6))).unwrap();
	let error = std::iter::from_fn(|| schedule.next(None).transpose())
		.find_map(Result::err)
		.unwrap();
	assert!(error.to_string().contains("decode deadline"), "{error}");
}

/// A PID never holds more in its decoder buffer than it has: the next unit waits for the
/// one before it to decode.
#[test]
fn a_full_decoder_buffer_holds_the_next_unit() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
	schedule.set_rate(Some(RATE)).unwrap();
	// Room for ten packets.
	let small = Buffer::new(100_000_000).with_decoder(10 * PAYLOAD, REACH);
	schedule.set_buffer(Pid(1), small).unwrap();
	schedule
		.push(Unit::new(Pid(1), timing(1_000), unit(1, 8)).with_keyframe(true))
		.unwrap();
	schedule.push(Unit::new(Pid(1), timing(1_100), unit(1, 8))).unwrap();
	let sent: Vec<_> = drain(&mut schedule)
		.into_iter()
		.filter_map(|(index, per_pid, _)| per_pid.get(&Pid(1)).map(|&n| (index, n)))
		.collect();
	// The first unit goes at once; the second fills what is left, then the rest once the
	// first decodes in slot 41.
	assert_eq!(sent, [(32, 8), (36, 2), (41, 6)]);
}

/// Packetize a PES with exactly `bytes` elementary bytes, each its offset's low byte, and
/// adaptation stuffing.
fn audio(bytes: usize) -> Vec<u8> {
	let mut pes: Vec<u8> = (0..14 + bytes).map(|i| i as u8).collect();
	pes[..14].copy_from_slice(&[0, 0, 1, 0xbd, 0, 0, 0x80, 0x80, 5, 0, 0, 0, 0, 0]);
	let mut out = Vec::new();
	for (index, body) in pes.chunks(PAYLOAD).enumerate() {
		let mut packet = [0xff; crate::packet::PACKET_SIZE];
		packet[..4].copy_from_slice(&[0x47, if index == 0 { 0x40 } else { 0 }, 1, 0x10]);
		if body.len() < PAYLOAD {
			packet[3] |= 0x20;
			packet[4] = (PAYLOAD - body.len() - 1) as u8;
			if packet[4] > 0 {
				packet[5] = 0;
			}
		}
		packet[crate::packet::PACKET_SIZE - body.len()..].copy_from_slice(body);
		out.extend(packet);
	}
	out
}

#[test]
fn an_oversized_ac3_frame_names_both_sizes_at_admission() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
	schedule
		.set_buffer(Pid(1), Buffer::new(2_000_000).with_decoder(2_592, REACH))
		.unwrap();
	let error = schedule
		.push(Unit::new(Pid(1), timing(1_000), audio(2_688)))
		.unwrap_err()
		.to_string();
	assert!(error.contains("2688"), "{error}");
	assert!(error.contains("2592"), "{error}");
	assert!(!schedule.queued(), "refusal must not partially queue a unit");
	// The 14-byte PES header waits in B with its unit (BSn includes BSoh, 2.4.2.3), so
	// 2,578 elementary bytes fill the buffer exactly and 2,580 overflow it.
	assert!(schedule.push(Unit::new(Pid(1), timing(1_000), audio(2_580))).is_err());
	for bytes in [2_304, 2_436, 2_578] {
		schedule.push(Unit::new(Pid(1), timing(1_000), audio(bytes))).unwrap();
	}
}

/// A unit with no packets, such as a dropped malformed section, has nothing to place.
#[test]
fn an_empty_unit_is_skipped() {
	for rate in [Some(RATE), None] {
		let mut schedule = Schedule::<()>::new(Duration::from_millis(100));
		schedule.set_rate(rate).unwrap();
		schedule.set_buffer(Pid(1), VIDEO).unwrap();
		schedule.push(Unit::new(Pid(1), timing(1_000), Vec::new())).unwrap();
		schedule
			.push(Unit::new(Pid(1), timing(1_040), unit(1, 2)).with_keyframe(true))
			.unwrap();
		let sent: usize = drain(&mut schedule)
			.iter()
			.filter_map(|(_, per_pid, _)| per_pid.get(&Pid(1)))
			.sum();
		assert_eq!(sent, 2, "{rate:?}");
	}
}

#[test]
fn freed_decoder_room_is_used_after_the_exact_in_slot_instant() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
	schedule.set_rate(Some(25_000_000)).unwrap();
	schedule
		.set_buffer(Pid(1), Buffer::new(2_000_000).with_decoder(2 * PAYLOAD, REACH))
		.unwrap();
	schedule
		.push(Unit::new(
			Pid(1),
			Timing {
				by: ms(1_006),
				decode: ms(1_007),
			},
			unit(1, 2),
		))
		.unwrap();
	schedule
		.push(Unit::new(
			Pid(1),
			Timing {
				by: ms(1_038),
				decode: ms(1_039),
			},
			unit(1, 2),
		))
		.unwrap();
	let mut sent = Vec::new();
	while let Some(slot) = schedule.next(None).unwrap() {
		for &position in slot.positions.as_ref().unwrap() {
			sent.push(packet_start(slot.pcr, 25_000_000.0) + position as f64 * 1504.0 / 25_000_000.0);
		}
	}
	assert_eq!(sent.len(), 4);
	assert!(sent[1] < 1.007);
	assert!(sent[2] >= 1.007 && sent[2] < 1.025, "exact release: {sent:?}");
}

/// The ATSC buffer holds each legal 48 kHz AC-3 frame until its own decode instant.
#[test]
fn atsc_ac3_frames_finish_at_every_high_bitrate() {
	for bitrate in [384_000usize, 448_000, 512_000, 640_000] {
		let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
		schedule.set_rate(Some(25_000_000)).unwrap();
		schedule
			.set_buffer(Pid(1), Buffer::new(2_000_000).with_decoder(2_592, REACH))
			.unwrap();
		let bytes = bitrate / 8 * 32 / 1_000;
		let packets = (bytes + 14).div_ceil(PAYLOAD);
		for frame in 0..64 {
			schedule
				.push(Unit::new(
					Pid(1),
					Timing {
						by: ms(999 + frame * 32),
						decode: ms(1_000 + frame * 32),
					},
					audio(bytes),
				))
				.unwrap();
		}
		let mut sent = 0;
		let mut frames = 0;
		let mut held = [0usize; 64];
		let mut free = 0.0f64;
		while let Some(slot) = schedule
			.next(None)
			.unwrap_or_else(|error| panic!("{bitrate} b/s: {error}"))
		{
			for (&position, packet) in slot
				.positions
				.as_ref()
				.unwrap()
				.iter()
				.zip(slot.packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0)
			{
				let at = packet_start(slot.pcr, 25_000_000.0) + position as f64 * 1504.0 / 25_000_000.0;
				if packet[1] & 0x40 != 0 {
					frames += 1;
				}
				let frame = frames - 1;
				free = free.max(at) + 1504.0 / 2_000_000.0;
				let decode = 1.0 + frame as f64 * 0.032;
				assert!(free <= decode + 1e-7, "{bitrate} frame{frame}: {free} > {decode}");
				held[frame] += payload(packet).len();
				let occupancy: usize = held
					.iter()
					.enumerate()
					.filter(|(i, _)| 1.0 + *i as f64 * 0.032 > at)
					.map(|(_, held)| held)
					.sum();
				assert!(occupancy <= 2_592, "{bitrate} at{at}: decoder holds{occupancy}");
				sent += 1;
			}
		}
		assert_eq!(sent, 64 * packets);
	}
}

/// A PID with no decoder buffer to respect goes out only in the slot before its own.
#[test]
fn an_unbounded_pid_goes_just_before_it_is_due() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(100));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.push(Unit::new(Pid(7), timing(1_000), unit(7, 2))).unwrap();
	let sent: Vec<_> = drain(&mut schedule)
		.into_iter()
		.filter_map(|(index, per_pid, _)| per_pid.get(&Pid(7)).map(|&n| (index, n)))
		.collect();
	assert_eq!(sent, [(39, 2)]);
}

/// Each PCR is the time of its slot's first byte at the rate, to within a tick of the
/// system clock, so a rate that does not divide into whole packets per slot moves it off
/// the grid by less than a packet. Under a rate set from the start, both are functions of
/// the slot alone, so a schedule started later lays the same slot alike.
#[test]
fn the_pcr_is_its_byte_position_at_the_rate() {
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	// 10 Mb/s is 166.2 packets a slot.
	let rate = 10_000_000;
	schedule.set_rate(Some(rate)).unwrap();
	schedule.set_buffer(Pid(1), VIDEO).unwrap();
	for at in 0..40 {
		schedule
			.push(Unit::new(Pid(1), timing(1_000 + 25 * at), unit(1, 1)))
			.unwrap();
	}
	let mut laid = 0u128;
	let mut first = None;
	while let Some(slot) = schedule.next(None).unwrap() {
		let base = *first.get_or_insert(u128::from(slot.pcr));
		let expected = base + laid * crate::packet::PACKET_SIZE as u128 * 8 * SYSTEM_CLOCK / u128::from(rate);
		assert!(u128::from(slot.pcr).abs_diff(expected) <= 1, "slot {}", slot.index);
		assert_eq!(
			u128::from(slot.pcr),
			Pace::new(rate, schedule.origin).pcr(slot.index),
			"slot {}",
			slot.index
		);
		let grid = grid_pcr(slot.index) + u128::from(crate::clock::PCR_OFFSET) * 8 * SYSTEM_CLOCK / u128::from(rate);
		let packet = crate::packet::PACKET_SIZE as u128 * 8 * SYSTEM_CLOCK / u128::from(rate);
		assert!(
			grid - u128::from(slot.pcr) < packet,
			"slot {} strays a packet off the grid",
			slot.index
		);
		laid += 1 + (slot.packets.len() / crate::packet::PACKET_SIZE + slot.nulls) as u128;
	}
}

/// A rate that takes over from another mid-stream counts on from the last byte the old rate
/// laid, so each PCR stays the time of its reference byte to within a tick or two (TR 101 290 asks
/// for 500 ns, 13.5 ticks) and the clock never steps back, however often the rate changes:
/// counted from the start of the timeline instead, the new rate's lattice would put its first
/// slot up to a packet off. Every slot still trails its grid boundary by less than a packet.
#[test]
fn a_rate_change_keeps_each_pcr_on_its_byte() {
	let rates = [
		10_000_000,
		2_500_000,
		7_300_001,
		1_000_003,
		999_999_937,
		150_001,
		3_000_000,
	];
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	schedule.set_rate(Some(rates[0])).unwrap();
	schedule.set_buffer(Pid(1), VIDEO).unwrap();
	for at in 0..80 {
		schedule
			.push(Unit::new(Pid(1), timing(1_000 + 25 * at), unit(1, 1)))
			.unwrap();
	}
	// The PCR, the rate and the packets of the slot before.
	let mut last: Option<(u128, u64, u128)> = None;
	let mut changes = 0;
	while let Some(slot) = schedule.next(None).unwrap() {
		let pace = slot.pace.expect("padded");
		// Compare packet starts across the rate change. The reference byte
		// moves by a different time at each rate.
		let pcr =
			u128::from(slot.pcr) - u128::from(crate::clock::PCR_OFFSET) * 8 * SYSTEM_CLOCK / u128::from(pace.rate());
		if let Some((before, rate, packets)) = last {
			let expected = before + packets * BITS * SYSTEM_CLOCK / u128::from(rate);
			assert!(
				pcr.abs_diff(expected) <= 2,
				"slot {}: PCR {pcr} after {packets} packets at {rate} b/s from {before}, not {expected}",
				slot.index
			);
			// The first slot at a new rate trails its boundary by less than a packet at the old one,
			// and its PCR by at most a tick more, rounding down.
			let packet = BITS * SYSTEM_CLOCK / u128::from(rate.min(pace.rate())) + 1;
			assert!(
				grid_pcr(slot.index) - pcr <= packet,
				"slot {} strays a packet off the grid",
				slot.index
			);
		}
		last = Some((
			pcr,
			pace.rate(),
			1 + (slot.packets.len() / crate::packet::PACKET_SIZE + slot.nulls) as u128,
		));
		// Change the rate every few slots, at uneven spacing.
		if slot.index % 7 == 3 {
			changes += 1;
			schedule.set_rate(Some(rates[changes % rates.len()])).unwrap();
		}
	}
	assert!(changes > rates.len(), "every rate change is crossed: {changes}");
}

/// After a rate takes over mid-stream, a PID waiting on its transport buffer resumes where
/// the buffer frees, counted from the pace's own first packet: counted from slot zero, the
/// jump would skip the rest of every slot the PID still fits in.
#[test]
fn a_waiting_pid_resumes_in_its_slot_after_a_rate_change() {
	// 1 Mb/s is 16.6 packets a slot, a few at a time through a 512-byte transport buffer.
	let slow = Buffer::new(1_000_000).with_decoder(1_000_000, Duration::from_secs(4));
	let mut schedule = Schedule::<()>::new(Duration::from_secs(4));
	schedule.set_rate(Some(20_000_000)).unwrap();
	schedule.set_clock(Pid(7));
	schedule.set_buffer(Pid(7), VIDEO).unwrap();
	schedule.set_buffer(Pid(9), slow).unwrap();
	schedule.push(Unit::new(Pid(9), timing(5_000), unit(9, 600))).unwrap();
	let mut sent = Vec::new();
	let mut changed = false;
	while let Some(slot) = schedule.next(None).unwrap() {
		let packets = slot
			.packets
			.as_chunks::<{ crate::packet::PACKET_SIZE }>()
			.0
			.iter()
			.filter(|packet| pid(*packet) == Pid(9))
			.count();
		if changed {
			sent.push(packets);
		} else if packets > 0 {
			schedule.set_rate(Some(10_000_000)).unwrap();
			changed = true;
		}
	}
	while sent.last() == Some(&0) {
		sent.pop();
	}
	assert!(sent.len() > 10, "the backlog spans the change: {sent:?}");
	// Every slot but the backlog's last carries what the PID's Rx passes on.
	assert!(sent[..sent.len() - 1].iter().all(|&packets| packets >= 15), "{sent:?}");
}

/// A cleared schedule starts a new timeline, which counts its rate from slot zero again
/// however the old one changed rate: counted on from a change later than its slots, each
/// would carry a single packet behind one stuck PCR.
#[test]
fn a_cleared_schedule_counts_its_rate_from_slot_zero() {
	let rate = 7_300_001;
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	schedule.set_rate(Some(10_000_000)).unwrap();
	schedule.set_buffer(Pid(1), VIDEO).unwrap();
	for at in 0..40 {
		schedule
			.push(Unit::new(Pid(1), timing(1_000 + 25 * at), unit(1, 1)))
			.unwrap();
	}
	for _ in 0..20 {
		schedule.next(Some(slot(ms(2_000)))).unwrap().expect("a slot");
	}
	schedule.set_rate(Some(rate)).unwrap();
	while schedule.next(None).unwrap().is_some() {}
	schedule.clear();
	for at in 0..4 {
		schedule
			.push(Unit::new(Pid(1), timing(200 + 25 * at), unit(1, 1)))
			.unwrap();
	}
	let mut laid = 0;
	while let Some(slot) = schedule.next(None).unwrap() {
		assert_eq!(slot.pace, Some(Pace::new(rate, schedule.origin)), "slot {}", slot.index);
		assert_eq!(
			u128::from(slot.pcr),
			Pace::new(rate, schedule.origin).pcr(slot.index),
			"slot {}",
			slot.index
		);
		laid += 1;
	}
	assert!(laid > 0, "the new timeline lays slots");
}

/// A rate that turns up mid-stream takes over the queue from the next slot.
#[test]
fn a_rate_takes_over_from_the_next_slot() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(100));
	schedule.set_buffer(Pid(1), VIDEO).unwrap();
	schedule
		.push(Unit::new(Pid(1), timing(1_000), unit(1, 8)).with_keyframe(true))
		.unwrap();
	schedule.push(Unit::new(Pid(1), timing(1_100), unit(1, 100))).unwrap();
	// Unpadded, both go out as soon as they are released, a window ahead: the slots before
	// the second unit's release are settled.
	let first: Vec<_> = std::iter::from_fn(|| schedule.next(Some(slot(ms(1_000)))).unwrap())
		.map(|slot| (slot.index, slot.packets.len() / crate::packet::PACKET_SIZE, slot.nulls))
		.collect();
	assert_eq!(first, [(36, 8, 0), (37, 0, 0), (38, 0, 0), (39, 0, 0)]);
	schedule.set_rate(Some(RATE)).unwrap();
	let sent: Vec<_> = drain(&mut schedule)
		.into_iter()
		.map(|(index, per_pid, _)| (index, per_pid.get(&Pid(1)).copied().unwrap_or(0)))
		.collect();
	assert_eq!(sent, [(40, 39), (41, 39), (42, 22), (43, 0), (44, 0)]);
}

/// Unpadded, a unit still incomplete in its due slot goes out whole there, a unit goes out
/// from the slot after the one before it even without a window, and the clock runs on to
/// the last decode time.
#[test]
fn unpadded_units_go_out_by_their_decode_time() {
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	// 2 Mb/s passes 33 packets a slot.
	schedule
		.set_buffer(Pid(1), Buffer::new(2_000_000).with_decoder(100_000, REACH))
		.unwrap();
	schedule
		.push(Unit::new(Pid(1), timing(1_000), unit(1, 50)).with_keyframe(true))
		.unwrap();
	schedule.push(Unit::new(Pid(1), timing(1_100), unit(1, 4))).unwrap();
	let sent: Vec<_> = drain(&mut schedule)
		.into_iter()
		.map(|(index, per_pid, nulls)| (index, per_pid.get(&Pid(1)).copied().unwrap_or(0), nulls))
		.collect();
	assert_eq!(sent, [(40, 50, 0), (41, 4, 0), (42, 0, 0), (43, 0, 0), (44, 0, 0)]);
}

#[test]
fn unpadded_units_on_a_pid_keep_their_order() {
	let marked = |mark: u8, count| {
		let mut packets = unit(1, count);
		for packet in packets.as_chunks_mut::<{ crate::packet::PACKET_SIZE }>().0 {
			packet[4] = mark;
		}
		packets
	};
	let mut schedule = Schedule::<()>::new(ms(500));
	// Slow enough to spread each unit over several slots.
	let buffer = Buffer::new(8_000_000).with_decoder(1_000_000, REACH);
	schedule.set_buffer(Pid(1), buffer).unwrap();
	// The second is due first, and the third is due while the first is part-way.
	for (mark, by) in [(0, 400), (1, 300), (2, 320)] {
		schedule.push(Unit::new(Pid(1), timing(by), marked(mark, 300))).unwrap();
	}
	let mut marks = Vec::new();
	while let Some(slot) = schedule.next(None).unwrap() {
		let packets = slot.packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0;
		marks.extend(
			packets
				.iter()
				.filter(|packet| pid(*packet) == Pid(1))
				.map(|packet| packet[4]),
		);
	}
	assert_eq!(marks.len(), 900);
	assert!(marks.is_sorted(), "a unit went out ahead of one pushed before it");
}

/// A slot of a 25 Mb/s CBR feed whose video takes 86 % of it still keeps the video within
/// its 512-byte transport buffer, which drains at Rx (moq-dev/moq#5142).
#[test]
fn a_full_slot_keeps_video_within_its_transport_buffer() {
	// 416 packets a slot at 25 Mb/s: the clock packet on the video PID, 358 video packets, 9 AC-3,
	// three MPEG audio PIDs of 5, 1 teletext, and nulls.
	let mut packets = unit(111, 358);
	packets.extend(unit(122, 9));
	for pid in [121, 123, 124] {
		packets.extend(unit(pid, 5));
	}
	packets.extend(unit(131, 1));
	let media = packets.len() / crate::packet::PACKET_SIZE;
	let mut slot = Slot {
		discontinuity: false,
		index: 0,
		pace: None,
		pcr: 0,
		packets,
		nulls: 416 - 1 - media,
		keyframe: false,
		units: vec![],
		positions: None,
		clocked: false,
		clock: None,
		tables: None,
		system: Vec::new(),
		completions: Vec::<(usize, Vec<()>)>::new(),
	};
	let mut null = unit(0, 1);
	(null[1], null[2]) = (0x1f, 0xff);
	let laid = slot.layout(packet(&unit(111, 1)), packet(&null)).0;

	// TB: 188 B in per packet on the PID, drained at Rx = 1.2 x 17,999,872 b/s.
	let drain = 21_599_846.0 / 8.0 * (188.0 * 8.0 / 25_000_000.0);
	let (mut tb, mut peak) = (0.0f64, 0.0f64);
	for _ in 0..4 {
		for packet in laid.chunks(188) {
			tb = (tb - drain).max(0.0);
			if pid(packet) == Pid(111) {
				tb += 188.0;
				peak = peak.max(tb);
			}
		}
	}
	assert!(peak <= 512.0, "TB peak {peak:.0} B");
}

/// The program tables go just ahead of the first packet muxed after them, on whichever PID
/// the round-robin lays out first, so they still lead the keyframe they were written for.
#[test]
fn the_tables_lead_every_packet_muxed_after_them() {
	// The PAT and PMT, a keyframe of one packet on PID 1, then four packets on PID 3.
	let mut packets = unit(0, 1);
	packets.extend(unit(100, 1));
	packets.extend(unit(1, 1));
	packets.extend(unit(3, 4));
	let mut slot = Slot {
		discontinuity: false,
		index: 0,
		pace: None,
		pcr: 0,
		packets,
		nulls: 2,
		keyframe: true,
		units: vec![Pid(1), Pid(3)],
		positions: None,
		clocked: false,
		clock: None,
		tables: None,
		system: vec![0, 100],
		completions: vec![(2, vec![2]), (3, vec![3])],
	};
	let mut null = unit(0, 1);
	(null[1], null[2]) = (0x1f, 0xff);
	let (laid, completions) = slot.layout(packet(&unit(1, 1)), packet(&null));
	let laid: Vec<u16> = laid.chunks(188).map(|packet| pid(packet).0).collect();
	assert_eq!(laid, [1, 0, 100, 3, 0x1fff, 3, 3, 1, 0x1fff, 3]);
	let completions: Vec<_> = completions
		.into_iter()
		.map(|(through, completions)| (through, completions[0]))
		.collect();
	assert_eq!(completions, [(4, 3), (8, 2)]);
}

/// A PAT and a multi-packet PMT go out at TBsys's rate rather than in a burst, still in
/// order ahead of the keyframe muxed after them, and the video they delay keeps within its
/// own transport buffer, even with a five-packet PMT or the video near its admission cap.
#[test]
fn a_multi_packet_pmt_is_paced_ahead_of_its_keyframe() {
	// The video's Rx is 1.2 x 17,999,872 b/s, as in the full-slot test above.
	const RX: u64 = 21_599_846;
	let video = Buffer::new(RX).with_decoder(1_000_000, REACH);
	let audio = Buffer::new(2_000_000).with_decoder(3_584, REACH);
	// 25 Mb/s slots whose video takes most of each alongside AC-3, MPEG audio and teletext:
	// (video packets, PMT packets).
	for (count, parts) in [(300, 3), (300, 5), (352, 3)] {
		let rate = 25_000_000;
		let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
		schedule.set_rate(Some(rate)).unwrap();
		schedule.set_clock(Pid(111));
		schedule.set_buffer(Pid(111), video).unwrap();
		let mut packets = unit(0, 1);
		for part in 0..parts {
			let mut pmt = unit(100, 1);
			pmt[4] = part;
			packets.extend(pmt);
		}
		schedule.lead(Tables::new(psi(packets, 111), Some(rate)));
		schedule
			.push(Unit::new(Pid(111), timing(1_000), unit(111, count)).with_keyframe(true))
			.unwrap();
		for (pid, count) in [(122, 9), (121, 5), (123, 5), (124, 5), (131, 1)] {
			schedule.set_buffer(Pid(pid.into()), audio).unwrap();
			schedule
				.push(Unit::new(Pid(pid.into()), timing(1_000), unit(pid, count)))
				.unwrap();
		}
		let mut clock = unit(111, 1);
		(clock[3], clock[4]) = (0x20, 183);
		let wire = wire(&mut schedule, &clock);

		let tables: Vec<usize> = (0..wire.len())
			.filter(|&k| [0, 100].contains(&pid(&wire[k].1).0))
			.collect();
		let order: Vec<u8> = tables.iter().skip(1).map(|&k| wire[k].1[4]).collect();
		assert_eq!(order, (0..parts).collect::<Vec<_>>(), "the PMT keeps its order");
		let keyframe = (0..wire.len())
			.find(|&k| pid(&wire[k].1) == Pid(111) && !payload(&wire[k].1).is_empty())
			.unwrap();
		assert!(tables.iter().all(|&k| k < keyframe), "the tables lead the keyframe");

		let (tbsys, bsys) = system_peaks(&wire, rate);
		assert!(tbsys <= 512.001, "TBsys peak {tbsys:.0} B, {parts} PMT packets");
		assert!(bsys <= 1536.001, "Bsys peak {bsys:.0} B, {parts} PMT packets");
		let (tb, _) = peaks(&wire, rate, &[111], RX as f64, f64::INFINITY);
		assert!(tb <= 512.001, "video TB peak {tb:.0} B, {parts} PMT packets");
	}
}

/// The PCR `packet`'s adaptation field carries, in system clock ticks.
fn pcr_of(packet: &[u8]) -> Option<u64> {
	let field = (packet[3] & 0x20 != 0 && packet[4] >= 7 && packet[5] & 0x10 != 0).then(|| &packet[6..12])?;
	let base = u64::from(field[0]) << 25
		| u64::from(field[1]) << 17
		| u64::from(field[2]) << 9
		| u64::from(field[3]) << 1
		| u64::from(field[4]) >> 7;
	Some(base * 300 + (u64::from(field[4] & 1) << 8 | u64::from(field[5])))
}

/// A PCR moves the PES it rides on by its field's bytes: into the last packet's stuffing,
/// or into one more packet where that has too little.
#[test]
fn a_pcr_reflows_the_pes_it_rides() {
	let body = |packets: &[u8]| -> Vec<u8> {
		packets
			.chunks(crate::packet::PACKET_SIZE)
			.flat_map(payload)
			.copied()
			.collect()
	};
	// With its 14-byte header: one packet with room, two with 7 bytes of stuffing, two full.
	for (bytes, count) in [(100, 1), (346, 2), (354, 3)] {
		let pes = audio(bytes);
		let ticks = 27_000_000 * 5 + 299;
		let out = with_pcr(&pes, ticks).expect("an exported PES takes a PCR");
		let packets: Vec<&[u8]> = out.chunks(crate::packet::PACKET_SIZE).collect();
		assert_eq!(packets.len(), count, "{bytes} bytes");
		assert_eq!(out.len(), count * crate::packet::PACKET_SIZE, "{bytes} bytes");
		assert_eq!(pcr_of(packets[0]), Some(ticks), "{bytes} bytes");
		assert!(
			packets[0][1] & 0x40 != 0,
			"{bytes} bytes: the first packet still starts the PES"
		);
		assert!(
			packets[1..]
				.iter()
				.all(|packet| packet[1] & 0x40 == 0 && pcr_of(packet).is_none()),
			"{bytes} bytes: the PCR and the PES start stay in the first packet"
		);
		assert_eq!(body(&out), body(&pes), "{bytes} bytes: the PES is unchanged");
		assert!(
			with_pcr(&out, ticks).is_none(),
			"a PES carrying a PCR already is left alone"
		);
	}
}

#[test]
fn identical_starts_are_separate_units() {
	let mut packets = audio(100);
	packets.extend_from_within(..);
	assert!(with_pcr(&packets, 0).is_none());
}

/// A slot's PCR rides the clock PID's packet when that PID can go out at once, sparing the
/// slot a clock packet; a slot with only another PID's packets opens with one of its own.
#[test]
fn the_pcr_rides_the_clock_pid_when_it_can() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.set_buffer(Pid(1), VIDEO).unwrap();
	schedule.set_buffer(Pid(2), VIDEO).unwrap();
	schedule.set_clock(Pid(1));
	schedule
		.push(Unit::new(Pid(1), timing(1_000), unit(1, 4)).with_keyframe(true))
		.unwrap();
	schedule.push(Unit::new(Pid(2), timing(2_000), unit(2, 4))).unwrap();
	let mut clock = unit(1, 1);
	(clock[3], clock[4]) = (0x20, 183);
	let mut null = unit(0, 1);
	(null[1], null[2]) = (0x1f, 0xff);
	let (mut sent, mut clocked) = (HashMap::<u16, usize>::new(), Vec::new());
	while let Some(mut slot) = schedule.next(None).unwrap() {
		let laid = slot.layout(packet(&clock), packet(&null)).0;
		assert_eq!(
			laid.len(),
			40 * crate::packet::PACKET_SIZE,
			"slot {} keeps its size",
			slot.index
		);
		let first = &laid[..crate::packet::PACKET_SIZE];
		match slot.clocked {
			true => {
				assert_eq!(pid(first), Pid(1), "slot {}", slot.index);
				assert_eq!(pcr_of(first), Some(schedule.on_wire(slot.pcr)), "slot {}", slot.index);
			}
			false => assert_eq!(first, &clock[..], "slot {} opens with a clock packet", slot.index),
		}
		for packet in laid.chunks(crate::packet::PACKET_SIZE).skip(usize::from(!slot.clocked)) {
			if [1, 2].contains(&pid(packet).0) {
				*sent.entry(pid(packet).0).or_default() += payload(packet).len();
				clocked.push((pid(packet).0, slot.clocked));
			}
		}
	}
	assert_eq!(
		sent,
		HashMap::from([(1, 4 * PAYLOAD), (2, 4 * PAYLOAD)]),
		"no payload is lost"
	);
	assert_eq!(
		clocked.first(),
		Some(&(1, true)),
		"the clock PID's unit carries its slot's PCR"
	);
	assert!(
		clocked
			.iter()
			.filter(|&&(pid, _)| pid == 2)
			.all(|&(_, clocked)| !clocked),
		"another PID's slot has its own clock packet"
	);
}

/// At 90 kb/s a slot alternates between one and two packets. In a one-packet slot, the
/// clock PID's packet carrying the PCR takes the only position, the one its clock packet
/// would have.
#[test]
fn the_pcr_rides_the_only_packet_of_a_one_packet_slot() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(500));
	schedule.set_rate(Some(90_000)).unwrap();
	schedule.set_buffer(Pid(1), VIDEO).unwrap();
	schedule.set_clock(Pid(1));
	for at in 0..8 {
		schedule
			.push(Unit::new(Pid(1), timing(1_000 + 125 * at), audio(100)).with_keyframe(at == 0))
			.unwrap();
	}
	let mut clock = unit(1, 1);
	(clock[3], clock[4]) = (0x20, 183);
	let mut null = unit(0, 1);
	(null[1], null[2]) = (0x1f, 0xff);
	let mut carried = Vec::new();
	while let Some(mut slot) = schedule.next(None).unwrap() {
		let laid = slot.layout(packet(&clock), packet(&null)).0;
		if slot.clocked {
			assert_eq!(pcr_of(&laid), Some(schedule.on_wire(slot.pcr)), "slot {}", slot.index);
			carried.push(laid.len() / crate::packet::PACKET_SIZE);
		}
	}
	assert_eq!(carried.len(), 8, "every PES carries its slot's PCR");
	assert!(carried.contains(&1), "some ride a one-packet slot: {carried:?}");
}

/// Each frame of a PES that packs several leaves B at its own decode time, the PES header
/// with the first, so the next PES goes in once the first frame is removed rather than the
/// last.
#[test]
fn packed_frames_leave_the_decoder_buffer_one_by_one() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
	schedule.set_rate(Some(RATE)).unwrap();
	// The packed PES's 1,514 bytes leave too little for the next one's 414 until its first
	// frame's 514 leave.
	schedule
		.set_buffer(Pid(1), Buffer::new(2_000_000).with_decoder(1_600, REACH))
		.unwrap();
	let frames = vec![
		Frame {
			decode: ms(1_000),
			bytes: 500,
		},
		Frame {
			decode: ms(1_024),
			bytes: 500,
		},
		Frame {
			decode: ms(1_048),
			bytes: 500,
		},
	];
	schedule
		.push(
			Unit::new(
				Pid(1),
				Timing {
					by: ms(999),
					decode: ms(1_000),
				},
				audio(1_500),
			)
			.with_frames(frames),
		)
		.unwrap();
	schedule
		.push(Unit::new(
			Pid(1),
			Timing {
				by: ms(1_099),
				decode: ms(1_100),
			},
			audio(400),
		))
		.unwrap();
	let mut null = unit(0, 1);
	(null[1], null[2]) = (0x1f, 0xff);
	let mut starts = Vec::new();
	while let Some(mut slot) = schedule.next(None).unwrap() {
		for (position, packet) in slot
			.layout(packet(&unit(9, 1)), packet(&null))
			.0
			.chunks(crate::packet::PACKET_SIZE)
			.enumerate()
		{
			if pid(packet) == Pid(1) && packet[1] & 0x40 != 0 {
				starts.push(packet_start(slot.pcr, RATE as f64) + position as f64 * 1504.0 / RATE as f64);
			}
		}
	}
	assert_eq!(starts.len(), 2);
	assert!(
		starts[1] >= 1.000 && starts[1] < 1.024,
		"the next PES starts at {}",
		starts[1]
	);
}

/// A packed PES must be whole by its first frame's decode time, so its send-ahead runs
/// from that frame's due slot, not its last's: here the PES needs over two slots at Rx.
#[test]
fn a_packed_pes_goes_out_ahead_of_its_first_frame() {
	let mut schedule = Schedule::<()>::new(Duration::from_secs(1));
	schedule.set_rate(Some(10_000_000)).unwrap();
	schedule
		.set_buffer(
			Pid(1),
			Buffer::new(2_000_000).with_decoder(12_896, Duration::from_nanos(12_896 * 8 * 1_000_000_000 / 2_000_000)),
		)
		.unwrap();
	schedule.set_buffer(Pid(2), VIDEO).unwrap();
	// Video pushed ahead of it starts the PES no earlier than its own due slot.
	schedule
		.push(Unit::new(Pid(2), timing(3_160), unit(2, 2)).with_keyframe(true))
		.unwrap();
	let frames = (0..5)
		.map(|i| Frame {
			decode: ms(3_200 + 32 * i),
			bytes: 2_560,
		})
		.collect();
	schedule
		.push(
			Unit::new(
				Pid(1),
				Timing {
					by: ms(3_199),
					decode: ms(3_200),
				},
				audio(12_800),
			)
			.with_frames(frames),
		)
		.unwrap();
	while schedule.queued() {
		schedule.next(Some(u128::MAX)).unwrap();
	}
}

fn packet(bytes: &[u8]) -> &crate::packet::TsPacket {
	bytes.try_into().unwrap()
}

#[test]
fn packed_completions_follow_the_final_wire_packet_across_slots() {
	let mut schedule = Schedule::new(Duration::ZERO);
	schedule.set_clock(Pid(7));
	schedule.set_rate(Some(3 * PACKET)).unwrap();
	schedule.set_ended(true);
	schedule.complete("first");
	schedule.complete("second");
	schedule
		.push(Unit::new(Pid(11), timing(0), unit(11, 5)).with_frames(vec![
			Frame {
				decode: Duration::ZERO,
				bytes: 2 * PAYLOAD,
			},
			Frame {
				decode: ms(25),
				bytes: 3 * PAYLOAD,
			},
		]))
		.unwrap();
	let mut media = 0;
	let mut completed = Vec::new();
	let mut slots = 0;
	while let Some(mut slot) = schedule.advance(None, false).unwrap() {
		slots += 1;
		let (wire, mut done) = slot.layout(packet(&unit(7, 1)), &crate::write::NULL_PACKET);
		for (index, p) in wire.as_chunks::<188>().0.iter().enumerate() {
			if pid(p) == Pid(11) {
				media += 1;
			}
			if done.front().is_some_and(|(through, _)| *through == index + 1) {
				assert_eq!((pid(p), media), (Pid(11), 5));
				completed.extend(done.pop_front().unwrap().1);
			}
		}
		assert!(done.is_empty());
	}
	assert!(slots > 1);
	assert_eq!(completed, ["first", "second"]);
}

#[test]
fn refuse_invalid_grid_and_truncated_packets_before_queueing() {
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	for rate in [0, PACKET, MAX_MUX_RATE + 1] {
		assert!(matches!(schedule.set_rate(Some(rate)), Err(Error::MuxRate(_))));
	}
	assert!(matches!(
		schedule.set_buffer(Pid(7), Buffer { leak: Some(0), ..VIDEO }),
		Err(Error::Buffer(Pid(7)))
	));
	let mut invalid = unit(7, 1);
	invalid[3] = 0x30;
	invalid[4] = 255;
	for packets in [vec![0x47; 187], invalid] {
		assert!(matches!(
			schedule.push(Unit::new(Pid(7), timing(10), packets)),
			Err(Error::Packets)
		));
	}
	assert!(schedule.is_empty());
}

#[test]
fn placed_frames_free_room_at_the_next_slot_boundary() {
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	schedule.set_rate(Some(RATE)).unwrap();
	schedule
		.set_buffer(
			Pid(1),
			Buffer {
				size: Some(2592),
				..VIDEO
			},
		)
		.unwrap();
	schedule
		.push(Unit::placed(Pid(1), ms(950), ms(1000), audio(5120)).with_frames(vec![
			Frame {
				decode: ms(1000),
				bytes: 2560,
			},
			Frame {
				decode: ms(1032),
				bytes: 2560,
			},
		]))
		.unwrap();
	let out = drain(&mut schedule);
	let last = out
		.iter()
		.rev()
		.find(|(_, pids, _)| pids.contains_key(&Pid(1)))
		.unwrap()
		.0;
	assert_eq!(last, 41, "the second frame fits between 1000 and 1025 ms");
}

#[test]
fn a_refused_unit_leaves_its_tables_to_the_next_and_takes_its_data() {
	let mut schedule = Schedule::new(Duration::ZERO);
	schedule
		.set_buffer(
			Pid(1),
			Buffer {
				size: Some(256),
				..VIDEO
			},
		)
		.unwrap();
	schedule.lead(Tables {
		added: vec![Pid(1)],
		..Tables::new(psi(marked_tables(1, 1), 7), Some(RATE))
	});
	schedule.complete(77);
	assert!(matches!(
		schedule.push(Unit::new(Pid(1), timing(25), audio(300))),
		Err(Error::Unit { .. })
	));
	assert!(schedule.advance(None, false).unwrap().is_none());
	schedule.complete(78);
	schedule.push(Unit::new(Pid(1), timing(50), audio(200))).unwrap();
	let mut tables = 0;
	let mut delivered = Vec::new();
	while let Some(mut out) = schedule.advance(None, false).unwrap() {
		tables += usize::from(out.tables.is_some());
		for (_, items) in out.layout(packet(&unit(7, 1)), &crate::write::NULL_PACKET).1 {
			delivered.extend(items);
		}
	}
	assert_eq!((tables, delivered), (1, vec![78]));
}

#[test]
fn final_removal_outlasts_the_transport_deadline() {
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	schedule
		.push(Unit::new(
			Pid(1),
			Timing {
				by: ms(1000),
				decode: ms(1001),
			},
			unit(1, 1),
		))
		.unwrap();
	assert_eq!(drain(&mut schedule).last().unwrap().0, 41);
}

#[test]
fn skipping_an_empty_live_grid_flags_only_the_resumed_slot() {
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	schedule.push(Unit::new(Pid(1), timing(100), unit(1, 1))).unwrap();
	drain(&mut schedule);
	schedule.skip_empty(200).unwrap();
	assert!(schedule.advance(Some(202), true).unwrap().unwrap().discontinuity);
	assert!(!schedule.advance(Some(202), true).unwrap().unwrap().discontinuity);
}

fn packet_start(pcr: u64, rate: f64) -> f64 {
	pcr as f64 / SYSTEM_CLOCK as f64 - crate::clock::PCR_OFFSET as f64 * 8.0 / rate
}

/// A unit decoding as early as [`LEAD`] before the media's zero goes out ahead of it by the
/// whole window, on a PCR that wraps below zero as its DTS does.
#[test]
fn a_unit_decoding_before_the_media_zero_goes_out_in_time() {
	for window in [0, 500, 1_975] {
		let window = Duration::from_millis(window);
		let mut schedule = Schedule::<()>::new(window);
		schedule.set_rate(Some(RATE)).unwrap();
		schedule.set_buffer(Pid(1), Buffer { reach: window, ..VIDEO }).unwrap();
		let decode = schedule.origin() - LEAD;
		schedule
			.push(Unit::new(Pid(1), Timing { by: decode, decode }, unit(1, 1)).with_keyframe(true))
			.unwrap();
		let slot = schedule.next(None).unwrap().unwrap();
		assert_eq!(slot.packets.len(), crate::packet::PACKET_SIZE);
		assert_eq!(slot.index, super::slot(decode) - super::slot(window));
		let wrap = i128::from(crate::mux_rate::PCR_WRAP);
		let sent = i128::from(schedule.on_wire(slot.pcr)) - wrap;
		let dts = -(LEAD.as_nanos() as i128) * 27 / 1_000;
		let ahead = (window + PCR_INTERVAL).as_nanos() as i128 * 27 / 1_000;
		let packet = (BITS * SYSTEM_CLOCK).div_ceil(u128::from(RATE)) as i128;
		assert!((dts - sent - ahead).abs() < packet, "sent {sent} for {dts}");
	}
}

/// The window moves the origin, but not the wire from the media's zero on, whatever the packet phase.
#[test]
fn the_origin_leaves_the_wire_alone() {
	for rate in [Some(RATE), Some(5_000_017), Some(38_810_700), None] {
		let laid = |window: Duration| {
			let mut schedule = Schedule::<()>::new(window);
			schedule.set_rate(rate).unwrap();
			schedule
				.set_buffer(
					Pid(1),
					Buffer {
						reach: Duration::from_millis(100),
						..VIDEO
					},
				)
				.unwrap();
			let origin = schedule.origin();
			for at in 0..40 {
				let at = origin + ms(1_000 + 33 * at);
				schedule
					.push(Unit::new(Pid(1), Timing { by: at, decode: at }, unit(1, 9)).with_keyframe(true))
					.unwrap();
			}
			let mut slots = Vec::new();
			while let Some(slot) = schedule.next(None).unwrap() {
				let index = slot.index - super::slot(origin);
				slots.push((
					index,
					schedule.on_wire(slot.pcr),
					slot.packets,
					slot.positions,
					slot.nulls,
				));
			}
			(origin, slots)
		};
		let (near, far) = (laid(Duration::from_millis(500)), laid(Duration::from_secs(7)));
		assert_ne!(near.0, far.0);
		assert_eq!(near.1, far.1, "rate {rate:?}");
	}
}

/// A window past what a slot can count still has an origin, whose times the queue refuses.
#[test]
fn an_endless_window_has_an_origin() {
	let mut schedule = Schedule::<()>::new(Duration::MAX);
	schedule.set_rate(Some(MAX_MUX_RATE)).unwrap();
	assert_eq!(schedule.origin(), Duration::from_secs(u64::MAX));
	let _ = schedule.on_wire(u64::MAX);
}

/// Tables queued at a slower rate cannot restore it once the multiplex is raised, while they
/// still end padding, and a raise never lowers, starts padding or takes an invalid rate.
#[test]
fn queued_tables_cannot_undo_a_raised_rate() {
	for queued in [true, false] {
		let mut schedule = Schedule::<()>::new(Duration::ZERO);
		schedule.set_rate(Some(RATE)).unwrap();
		schedule.lead(adding(Some(RATE), 1));
		if !queued {
			schedule.raise_rate(2 * RATE).unwrap();
		}
		schedule
			.push(Unit::new(Pid(1), timing(1_000), unit(1, 1)).with_keyframe(true))
			.unwrap();
		if queued {
			schedule.raise_rate(2 * RATE).unwrap();
		}
		schedule.raise_rate(RATE).unwrap();
		assert!(matches!(schedule.raise_rate(PACKET), Err(Error::MuxRate(PACKET))));
		assert_eq!(schedule.rate(), Some(2 * RATE));
		let mut tables = 0;
		while let Some(slot) = schedule.next(None).unwrap() {
			tables += usize::from(slot.tables.is_some());
			assert_eq!(
				slot.pace.unwrap().rate(),
				2 * RATE,
				"queued {queued}, slot {}",
				slot.index
			);
		}
		assert!(tables > 0);
		assert_eq!(schedule.rate(), Some(2 * RATE));

		schedule.lead(self::tables(None));
		schedule
			.push(Unit::new(Pid(1), timing(2_000), unit(1, 1)).with_keyframe(true))
			.unwrap();
		schedule.raise_rate(3 * RATE).unwrap();
		drain(&mut schedule);
		assert_eq!(schedule.rate(), None, "tables that end the padding still do");
		schedule.raise_rate(3 * RATE).unwrap();
		assert_eq!(schedule.rate(), None);
	}
}

/// A program with no streams left announces it from the next slot, over as many as a slow
/// multiplex takes, with no unit to lead.
#[test]
fn a_program_without_streams_announces_its_tables() {
	for rate in [None, Some(2 * PACKET), Some(RATE)] {
		let mut schedule = Schedule::<()>::new(Duration::ZERO);
		let psi = tables(rate).psi;
		schedule.clock_only(psi.clone()).unwrap();
		assert!(schedule.is_empty(), "no clock runs yet");
		schedule.set_rate(rate).unwrap();
		schedule
			.push(Unit::new(Pid(1), timing(1_000), unit(1, 1)).with_keyframe(true))
			.unwrap();
		drain(&mut schedule);
		schedule.clock_only(psi).unwrap();
		let next = schedule.core.upcoming().unwrap();
		let slots = drain(&mut schedule);
		assert_eq!(slots[0].0, next, "rate {rate:?}");
		let sent = |pid| {
			slots
				.iter()
				.filter_map(|(_, pids, _)| pids.get(&Pid(pid)))
				.sum::<usize>()
		};
		assert_eq!((sent(0), sent(100)), (1, 1), "rate {rate:?}");
		assert_eq!(schedule.rate(), rate);
	}
}

/// [`Schedule::tables_slot`] is where the tables leading a unit then begin: as far ahead as the
/// buffer reaches, from the last deadline where that is sooner, but not across a silence.
#[test]
fn tables_begin_in_the_slot_predicted() {
	for (by, buffer) in [
		(1_100, Some(VIDEO)),
		(1_100, None),
		(1_500, None),
		(1_500, Some(VIDEO)),
		(5_000, None),
		(5_000, Some(VIDEO)),
	] {
		let mut schedule = Schedule::<()>::new(Duration::from_millis(200));
		schedule.set_rate(Some(RATE)).unwrap();
		if let Some(buffer) = buffer {
			schedule.set_buffer(Pid(1), buffer).unwrap();
		}
		schedule
			.push(Unit::new(Pid(1), timing(1_000), unit(1, 1)).with_keyframe(true))
			.unwrap();
		while schedule.queued() {
			schedule.next(None).unwrap();
		}
		let predicted = schedule.tables_slot(ms(by), buffer.as_ref());
		schedule.lead(tables(Some(RATE)));
		schedule
			.push(Unit::new(Pid(1), timing(by), unit(1, 1)).with_keyframe(true))
			.unwrap();
		let begun = loop {
			let slot = schedule.next(None).unwrap().unwrap();
			if !table_marks(&slot).is_empty() {
				break slot.index;
			}
		};
		assert_eq!(begun, predicted, "due at {by} ms, buffer {buffer:?}");
	}
}

/// The error that fails a slot part-way comes back from every later call, until the schedule is
/// cleared for another timeline.
#[test]
fn an_error_ends_the_timeline_until_cleared() {
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	schedule.set_rate(Some(4 * PACKET)).unwrap();
	schedule
		.push(Unit::new(Pid(1), timing(1_010), unit(1, 30)).with_keyframe(true))
		.unwrap();
	// It finishes in the slot that fails, which leaves it queued with nothing to send.
	schedule
		.push(Unit::placed(Pid(2), ms(1_000), ms(1_001), unit(2, 1)).with_keyframe(true))
		.unwrap();
	let error = loop {
		match schedule.next(None) {
			Ok(slot) => assert!(slot.is_some(), "the unit cannot be on time"),
			Err(error) => break error,
		}
	};
	assert!(matches!(error, Error::Rate { pid: Pid(1), .. }));
	assert!(schedule.core.backlog(8192).2);
	schedule
		.push(Unit::new(Pid(1), timing(2_000), unit(1, 1)).with_keyframe(true))
		.unwrap();
	for known in [None, Some(0), Some(u128::MAX)] {
		assert_eq!(schedule.next(known).err().unwrap().to_string(), error.to_string());
	}
	schedule.clear();
	schedule
		.push(Unit::new(Pid(1), timing(1_000), unit(1, 1)).with_keyframe(true))
		.unwrap();
	assert!(!drain(&mut schedule).is_empty());
}

/// A transport buffer of one packet never empties enough for another once its times round to
/// nanoseconds, so it is refused, as is a rate past nanosecond resolution. One byte more flows.
#[test]
fn a_transport_buffer_holds_more_than_a_packet() {
	for rate in [1_000_000, 2_000_000, 100_000_007] {
		let mut schedule = Schedule::<()>::new(Duration::ZERO);
		schedule.set_rate(Some(RATE)).unwrap();
		let buffer = |transport| Buffer {
			rate,
			transport,
			..VIDEO
		};
		assert!(matches!(
			schedule.set_buffer(Pid(1), buffer(crate::packet::PACKET_SIZE)),
			Err(Error::Buffer(Pid(1)))
		));
		schedule
			.set_buffer(Pid(1), buffer(crate::packet::PACKET_SIZE + 1))
			.unwrap();
		schedule
			.push(Unit::placed(Pid(1), ms(50), ms(1_000), unit(1, 3)).with_keyframe(true))
			.unwrap();
		let sent: usize = drain(&mut schedule)
			.iter()
			.filter_map(|(_, pids, _)| pids.get(&Pid(1)))
			.sum();
		assert_eq!(sent, 3, "Rx {rate}");
	}
	let endless = Buffer {
		rate: u64::MAX,
		..VIDEO
	};
	assert!(Schedule::<()>::new(Duration::ZERO).set_buffer(Pid(1), endless).is_err());
}

/// Announcing a program without streams leaves the rate that tables already queued bring.
#[test]
fn announcing_no_streams_keeps_a_queued_rate() {
	for queued in [Some(2 * RATE), None] {
		let mut schedule = Schedule::<()>::new(Duration::ZERO);
		schedule.set_rate(Some(RATE)).unwrap();
		schedule
			.push(Unit::new(Pid(1), timing(1_000), unit(1, 1)).with_keyframe(true))
			.unwrap();
		drain(&mut schedule);
		schedule.lead(tables(queued));
		schedule
			.push(Unit::new(Pid(1), timing(1_200), unit(1, 1)).with_keyframe(true))
			.unwrap();
		schedule.clock_only(tables(None).psi).unwrap();
		drain(&mut schedule);
		assert_eq!(schedule.rate(), queued);
	}
}

/// Only a placed unit is timed by a byte, so a prefix on any other is refused, not ignored.
#[test]
fn a_prefix_needs_a_placed_unit() {
	let mut schedule = Schedule::<()>::new(Duration::from_millis(25));
	let deadline = Unit::new(Pid(1), timing(100), unit(1, 1)).with_prefix(1);
	assert!(matches!(schedule.push(deadline), Err(Error::FrameRange(Pid(1)))));
	assert!(!schedule.queued());
	let placed = Unit::placed(Pid(1), ms(100), ms(100), unit(1, 1)).with_prefix(1);
	schedule.push(placed).unwrap();
	assert!(schedule.queued());
}

/// Placed units that come faster than they pass on do not queue without bound: past the multiplex
/// rate they fail the export, and past what their own transport buffer passes they are refused alone.
/// https://github.com/moq-dev/kodecs/issues/528
#[test]
fn placed_units_past_the_rate_do_not_queue_without_bound() {
	for (rx, shared) in [(10_000_000, true), (1_000_000, false)] {
		let mut schedule = Schedule::<()>::new(ms(200));
		schedule.set_rate(Some(RATE)).unwrap();
		schedule.set_clock(Pid(1));
		schedule.set_buffer(Pid(5), Buffer::new(rx)).unwrap();
		let (mut most, mut error, mut refused) = (0, None, 0);
		for index in 0..2_000 {
			let at = ms(1_000 + index * 10);
			match schedule.push(Unit::placed(Pid(5), at, at, unit(5, 20))) {
				Ok(()) => {}
				Err(Error::Blocked(Pid(5))) => refused += 1,
				Err(error) => panic!("{error}"),
			}
			error = std::iter::from_fn(|| schedule.next(Some(slot(at))).transpose()).find_map(Result::err);
			if error.is_some() {
				break;
			}
			most = most.max(schedule.core.backlog(8192).0);
		}
		assert_eq!(
			matches!(error, Some(Error::Rate { pid: Pid(5), .. })),
			shared,
			"{error:?}"
		);
		assert_eq!(refused > 1_000, !shared, "{refused} units refused");
		// A second for what its PID takes, and one for the multiplex.
		assert!(most <= 200, "{most} units queued");
	}
}

/// A decode time hours past its placement lays no more slots than a decoder may hold data for.
/// https://github.com/moq-dev/kodecs/issues/529
#[test]
fn a_far_decode_time_lays_no_hours_of_slots() {
	for rate in [None, Some(RATE)] {
		let mut schedule = Schedule::<()>::new(ms(200));
		schedule.set_rate(rate).unwrap();
		schedule.set_clock(Pid(1));
		let hour = Duration::from_secs(3_600);
		let _ = schedule.push(Unit::placed(Pid(5), ms(100), ms(100) + hour, unit(5, 1)));
		let slots = std::iter::from_fn(|| schedule.next(None).unwrap()).count();
		assert!(slots <= 45, "{rate:?}: {slots} slots");
	}
}

/// Tables of one program that lists `streams` by PID and type, clocked on PID 1.
fn listing(streams: &[(u16, u8)]) -> Tables {
	let version = crate::packet::VersionNumber::default();
	let pat = crate::psi::Pat {
		transport_stream_id: 1,
		programs: vec![crate::psi::Association {
			program_number: 1,
			pmt_pid: Pid(100),
		}],
	};
	let streams = streams.iter().map(|&(pid, stream_type)| crate::psi::Es {
		stream_type,
		pid: Pid(pid),
		descriptors: Vec::new(),
	});
	let pmt = crate::psi::Pmt {
		program_number: 1,
		pcr_pid: Some(Pid(1)),
		program_info: Vec::new(),
		streams: streams.collect(),
	};
	let mut packets = Vec::new();
	for (pid, section) in [
		(Pid::PAT, crate::psi::encode_pat(&pat, version).unwrap()),
		(Pid(100), crate::psi::encode_pmt(&pmt, version).unwrap()),
	] {
		crate::write::section_packets(&mut packets, pid, &section, false).unwrap();
	}
	Tables::new(psi(packets, 1), Some(RATE))
}

/// The tables that lead a unit say how long its stream may be held, those in force once they have, and
/// a new timeline keeps to those last in force. A stream they do not list is held a second.
#[test]
fn the_tables_say_how_long_a_unit_may_be_held() {
	let mut schedule = Schedule::<()>::new(ms(200));
	schedule.set_rate(Some(RATE)).unwrap();
	let mut at = ms(1_000);
	let mut held = |schedule: &mut Schedule, pid: u8, seconds: u64| {
		for over in [1, 0] {
			let decode = at + Duration::from_secs(seconds) + Duration::from_nanos(over);
			let pushed = schedule.push(Unit::placed(Pid(pid.into()), at, decode, unit(pid, 1)));
			match over {
				0 => pushed.unwrap(),
				_ => assert!(
					matches!(pushed, Err(Error::Hold { limit, .. }) if limit.as_secs() == seconds),
					"PID {pid}: {pushed:?}"
				),
			}
		}
		at += ms(100);
	};
	held(&mut schedule, 5, 1);
	schedule.lead(listing(&[(2, 0x02), (3, 0x1b), (5, 0x06)]));
	held(&mut schedule, 2, 60);
	held(&mut schedule, 3, 10);
	held(&mut schedule, 5, 1);
	held(&mut schedule, 6, 1);
	while schedule.queued() {
		schedule.next(None).unwrap();
	}
	schedule.clear();
	held(&mut schedule, 3, 10);
	schedule.lead(listing(&[(3, 0x06)]));
	held(&mut schedule, 3, 1);
}

/// Neither the minute an MPEG-2 picture may wait to decode nor a deadline already missed lets units
/// that come faster than they pass on queue for longer than the window, or a second. Only what the
/// multiplex rate is short of fails the export.
#[test]
fn a_flood_with_nothing_due_soon_is_bounded() {
	const COUNT: usize = 60;
	let slow = Buffer::new(1_000_000);
	let fast = Buffer::new(10_000_000);
	for (window, seconds) in [(200, 1), (2_000, 2)] {
		for (late, buffer, passes, fails) in [
			(false, Some(fast), 10_000_000, true),
			(false, Some(slow), 1_000_000, false),
			(false, Some(fast.with_leak(1_000_000)), 1_000_000, false),
			(true, Some(fast), 10_000_000, false),
			(true, Some(slow), 1_000_000, false),
			(true, None, RATE, false),
		] {
			let mut schedule = Schedule::<()>::new(ms(window));
			schedule.set_rate(Some(RATE)).unwrap();
			if let Some(buffer) = buffer {
				schedule.set_buffer(Pid(5), buffer).unwrap();
			}
			schedule.lead(listing(&[(5, 0x02)]));
			// The timeline is past the deadline of what comes late.
			schedule.push(Unit::new(Pid(1), timing(950), unit(1, 1))).unwrap();
			while schedule.next(None).unwrap().is_some() {}
			let (mut most, mut error, mut refused) = (0, None, 0);
			for index in 0..1_000 {
				let at = ms(1_000 + index * 10);
				let packets = unit(5, COUNT);
				let unit = match late {
					false => Unit::placed(Pid(5), at, at + Duration::from_secs(59), packets),
					true => Unit::new(Pid(5), timing(900), packets),
				};
				match schedule.push(unit) {
					Ok(()) => {}
					Err(Error::Blocked(Pid(5))) => refused += 1,
					Err(error) => panic!("{error}"),
				}
				error = std::iter::from_fn(|| schedule.next(Some(slot(at))).transpose()).find_map(Result::err);
				if error.is_some() {
					break;
				}
				most = most.max(schedule.core.backlog(8192).0);
			}
			let case = format!("late {late}, window {window}, {buffer:?}");
			assert_eq!(
				matches!(error, Some(Error::Rate { pid: Pid(5), .. })),
				fails,
				"{case}: {error:?}"
			);
			assert_eq!(refused > 500, !fails, "{case}: {refused} refused");
			// What its own PID passes in that time.
			let holds = passes * seconds / (COUNT as u64 * PACKET / 40);
			let least = if fails { holds / 3 } else { holds * 3 / 4 };
			assert!(
				(least..=holds + 10).contains(&(most as u64)),
				"{case}: {most} units queued of {holds}"
			);
		}
	}
}

/// Media that comes all at once after a stall, long past due, fails nothing: the multiplex catches up.
#[test]
fn a_burst_after_a_stall_catches_up() {
	let mut schedule = Schedule::<()>::new(ms(200));
	schedule.set_rate(Some(5_000_000)).unwrap();
	schedule.set_buffer(Pid(1), VIDEO).unwrap();
	// 4 Mb/s of video at 25 pictures a second. Three seconds of it come at once, and more once those
	// are through.
	let picture = |index: u64| Unit::new(Pid(1), timing(1_000 + index * 40), unit(1, 106));
	let mut sent = 0;
	let mut lay = |schedule: &mut Schedule, at: u64| {
		while let Some(slot) = schedule.advance(Some(slot(ms(at))), true).unwrap() {
			sent += slot
				.packets
				.as_chunks::<188>()
				.0
				.iter()
				.filter(|packet| pid(*packet) == Pid(1))
				.count();
		}
	};
	for index in 0..700 {
		let come = match index {
			0..50 | 600.. => index..index + 1,
			130 => 50..126,
			_ => 0..0,
		};
		for index in come {
			schedule.push(picture(index)).unwrap();
		}
		lay(&mut schedule, 900 + index * 40);
	}
	schedule.set_ended(true);
	while let Some(slot) = schedule.next(None).unwrap() {
		sent += slot
			.packets
			.as_chunks::<188>()
			.0
			.iter()
			.filter(|packet| pid(*packet) == Pid(1))
			.count();
	}
	assert_eq!(sent, (50 + 76 + 100) * 106);
}

/// Without a rate, what comes faster than its transport buffer passes still goes out by when it decodes,
/// so none is refused.
#[test]
fn an_unpadded_flood_goes_out_when_due() {
	let mut schedule = Schedule::<()>::new(ms(200));
	schedule.set_buffer(Pid(5), Buffer::new(1_000_000)).unwrap();
	let mut sent = 0;
	for index in 0..500 {
		let at = ms(1_000 + index * 10);
		schedule
			.push(Unit::placed(Pid(5), at, at + ms(100), unit(5, 60)))
			.unwrap();
		while let Some(slot) = schedule.next(Some(slot(at))).unwrap() {
			sent += slot.packets.len() / 188;
		}
	}
	sent += drain(&mut schedule)
		.iter()
		.filter_map(|(_, pids, _)| pids.get(&Pid(5)))
		.sum::<usize>();
	assert_eq!(sent, 500 * 60);
}

/// A unit behind one that fills the decoder buffer to the last byte waits until that decodes.
#[test]
fn a_full_decoder_buffer_blocks_what_follows() {
	for (hold, blocked) in [(900, false), (5_000, true)] {
		let mut schedule = Schedule::<()>::new(ms(200));
		schedule.set_rate(Some(RATE)).unwrap();
		schedule.lead(listing(&[(5, 0x1b)]));
		schedule
			.set_buffer(Pid(5), Buffer::new(10_000_000).with_decoder(20 * PAYLOAD, REACH))
			.unwrap();
		let at = ms(1_000);
		schedule
			.push(Unit::placed(Pid(5), at, at + ms(hold), unit(5, 20)))
			.unwrap();
		let next = schedule.push(Unit::placed(Pid(5), at, at + ms(hold + 40), unit(5, 1)));
		assert_eq!(matches!(next, Err(Error::Blocked(Pid(5)))), blocked, "{next:?}");
		drain(&mut schedule);
	}
}

/// A unit placed while the one ahead of it is still to pass through the transport buffer waits for
/// that, however long before either is pushed.
#[test]
fn a_slow_transport_buffer_blocks_what_follows() {
	for (count, blocked) in [(600, false), (900, true)] {
		let mut schedule = Schedule::<()>::new(ms(200));
		schedule.set_rate(Some(RATE)).unwrap();
		schedule.set_buffer(Pid(5), Buffer::new(1_000_000)).unwrap();
		// 188 bytes take 1.5 ms.
		schedule
			.push(Unit::placed(Pid(5), ms(60_000), ms(60_000), unit(5, count)))
			.unwrap();
		let next = schedule.push(Unit::placed(Pid(5), ms(60_100), ms(60_100), unit(5, 1)));
		assert_eq!(matches!(next, Err(Error::Blocked(Pid(5)))), blocked, "{next:?}");
		drain(&mut schedule);
	}
}

/// Late media that share a multiplex each fall behind, though none alone outpaces it.
#[test]
fn late_floods_share_one_rate() {
	let mut schedule = Schedule::<()>::new(ms(200));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.push(Unit::new(Pid(1), timing(950), unit(1, 1))).unwrap();
	drain(&mut schedule);
	let mut most = 0;
	for index in 0..2_000 {
		for pid in [5, 6] {
			match schedule.push(Unit::new(Pid(pid), timing(900), unit(pid as u8, 12))) {
				Ok(()) | Err(Error::Blocked(_)) => {}
				Err(error) => panic!("{error}"),
			}
		}
		while schedule.next(Some(slot(ms(1_000 + index * 10)))).unwrap().is_some() {}
		most = most.max(schedule.core.backlog(8192).0);
	}
	// A second of the multiplex rate on each.
	assert!((200..=280).contains(&most), "{most} units queued");
}

/// A unit due before one ahead of it on its PID may go out can never make it, so it is refused.
/// Without a rate nothing fails for being late, so that takes a second.
#[test]
fn a_unit_behind_one_released_after_it_is_due_is_refused() {
	for rate in [None, Some(RATE)] {
		let mut schedule = Schedule::<()>::new(ms(200));
		schedule.set_rate(rate).unwrap();
		schedule.set_buffer(Pid(1), VIDEO).unwrap();
		schedule.push(Unit::new(Pid(1), timing(60_000), unit(1, 1))).unwrap();
		let due = |at| Unit::new(Pid(1), timing(at), unit(1, 1));
		assert!(matches!(schedule.push(due(1_000)), Err(Error::Blocked(Pid(1)))));
		// The far one goes out from 59.8 s.
		schedule.push(due(59_900)).unwrap();
		assert_eq!(schedule.push(due(59_700)).is_ok(), rate.is_none());
		schedule.push(Unit::new(Pid(2), timing(1_000), unit(2, 1))).unwrap();
		assert_eq!(schedule.core.backlog(8192).0, if rate.is_none() { 4 } else { 3 });
	}
}

/// A picture too large to go out within a second, once begun, still yields to what is due before it
/// decodes, and fails nothing.
#[test]
fn a_begun_picture_takes_its_time() {
	let mut schedule = Schedule::<()>::new(ms(200));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.lead(listing(&[(1, 0x1b), (5, 0x02)]));
	let start = ms(1_000);
	schedule
		.push(Unit::placed(
			Pid(5),
			start,
			start + Duration::from_secs(10),
			unit(5, 6_000),
		))
		.unwrap();
	for index in 0..200 {
		schedule
			.push(Unit::new(Pid(1), timing(1_100 + index * 40), unit(1, 20)))
			.unwrap();
	}
	let slots = drain(&mut schedule);
	let last = slots.iter().rev().find(|(_, pids, _)| pids.contains_key(&Pid(5)));
	assert!(
		last.unwrap().0 > slot(start + Duration::from_secs(3)),
		"it shares the multiplex"
	);
}

/// Pictures that may wait a minute to decode still begin in time, and finish in time for the next on
/// their PID to, though media due sooner fill the multiplex.
#[test]
fn placed_units_go_ahead_of_media_to_begin_in_time() {
	let mut schedule = Schedule::<()>::new(Duration::from_secs(1));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.set_buffer(Pid(1), VIDEO).unwrap();
	schedule.lead(listing(&[(1, 0x1b), (5, 0x02)]));
	// The tables beside them put them ever further behind, well within the window.
	let mut units: Vec<_> = (0..240)
		.map(|index| (index, Unit::new(Pid(1), timing(2_000 + index * 25), unit(1, 40))))
		.collect();
	let minute = Duration::from_secs(59);
	units.push((80, Unit::placed(Pid(5), ms(3_000), ms(3_000) + minute, unit(5, 400))));
	units.push((100, Unit::placed(Pid(5), ms(3_500), ms(3_500) + minute, unit(5, 1))));
	units.sort_by_key(|&(order, _)| order);
	for (_, unit) in units {
		schedule.push(unit).unwrap();
	}
	let slots = drain(&mut schedule);
	let carries = slots.iter().filter(|(_, pids, _)| pids.contains_key(&Pid(5)));
	let carries: Vec<u128> = carries.map(|(index, ..)| *index).collect();
	assert!(
		carries[0] <= slot(ms(4_000)) + 1,
		"the first begins in slot {}",
		carries[0]
	);
	let last = carries.last().unwrap();
	assert!(*last <= slot(ms(4_500)) + 1, "the second begins in slot {last}");
}

/// A unit pushed long after its placement has as long to begin as one just placed.
#[test]
fn a_unit_pushed_late_has_time_to_begin() {
	let mut schedule = Schedule::<()>::new(ms(200));
	schedule.set_rate(Some(RATE)).unwrap();
	schedule.push(Unit::new(Pid(1), timing(6_000), unit(1, 1))).unwrap();
	drain(&mut schedule);
	// The second waits for the first, over two slots.
	for at in [1_000, 1_100] {
		schedule
			.push(Unit::placed(Pid(5), ms(at), ms(at), unit(5, 100)))
			.unwrap();
	}
	let slots = drain(&mut schedule);
	let sent: usize = slots.iter().filter_map(|(_, pids, _)| pids.get(&Pid(5))).sum();
	assert_eq!(sent, 200);
}

/// The frames of a packed PES are held from when the decoder buffer has room for them, or from the
/// placement where all of them fit.
#[test]
fn packed_frames_are_held_from_when_they_fit() {
	let push = |count: usize, bytes: usize, every: u64, size: Option<usize>| {
		let mut schedule = Schedule::<()>::new(ms(200));
		if let Some(size) = size {
			schedule
				.set_buffer(Pid(1), Buffer::new(2_000_000).with_decoder(size, REACH))
				.unwrap();
		}
		let frames = (0..count as u64).map(|index| Frame {
			decode: ms(1_100 + index * every),
			bytes,
		});
		schedule.push(Unit::placed(Pid(1), ms(1_000), ms(1_100), audio(count * bytes)).with_frames(frames.collect()))
	};
	// FFmpeg packs 2,930 bytes of audio: 22 frames of AC-3 at 32 kb/s, 0.67 s from the first to the last.
	push(22, 128, 32, Some(5_696)).unwrap();
	// 64 KB of them outlast any limit, but never all fit.
	push(500, 128, 32, Some(2_592)).unwrap();
	for size in [None, Some(100_000)] {
		assert!(matches!(push(500, 128, 32, size), Err(Error::Hold { .. })), "{size:?}");
	}
	// Frames a sender spreads out are held as long as those that fit together span.
	push(10, 128, 100, Some(1_000)).unwrap();
	assert!(matches!(push(10, 128, 200, Some(1_300)), Err(Error::Hold { .. })));
	// Each goes in as the third before it comes out.
	push(10, 128, 300, Some(400)).unwrap();
	assert!(matches!(push(10, 128, 400, Some(400)), Err(Error::Hold { .. })));
	// More bytes than there are.
	let mut schedule = Schedule::<()>::new(ms(200));
	let frame = |at| Frame {
		decode: ms(at),
		bytes: 200,
	};
	let packed = Unit::placed(Pid(1), ms(1_000), ms(1_000), audio(184)).with_frames(vec![frame(1_000), frame(1_001)]);
	assert!(matches!(schedule.push(packed), Err(Error::FrameRange(_))));
}

/// Tables whose unit was refused lead the next one, and a version that replaces them before then
/// still holds back the streams they add.
#[test]
fn tables_led_again_keep_the_streams_they_add() {
	let mut schedule = Schedule::<()>::new(ms(200));
	schedule.lead(adding(None, 5));
	let hour = Duration::from_secs(3_600);
	assert!(
		schedule
			.push(Unit::placed(Pid(5), ms(1_000), ms(1_000) + hour, unit(5, 1)))
			.is_err()
	);
	schedule.lead(tables(None));
	schedule.push(Unit::new(Pid(1), timing(1_100), unit(1, 1))).unwrap();
	schedule
		.push(Unit::placed(Pid(5), ms(900), ms(900), unit(5, 1)))
		.unwrap();
	let first = schedule.next(None).unwrap().unwrap();
	let pids: Vec<Pid> = first
		.packets
		.as_chunks::<188>()
		.0
		.iter()
		.map(|packet| pid(packet))
		.collect();
	assert_eq!(pids.first(), Some(&Pid::PAT), "{pids:?}");
}

/// What only its own PID holds up fails nothing for the others: a unit behind one placed an hour
/// ahead, or behind pictures that fill its decoder buffer for seconds yet, is refused.
#[test]
fn a_blocked_pid_leaves_the_others_running() {
	for (rate, far) in [(Some(RATE), true), (None, true), (Some(RATE), false)] {
		let mut schedule = Schedule::<()>::new(ms(200));
		schedule.set_rate(rate).unwrap();
		schedule.lead(Tables {
			rate,
			..listing(&[(1, 0x1b), (5, 0x1b)])
		});
		if !far {
			schedule
				.set_buffer(Pid(5), Buffer::new(100_000_000).with_decoder(20_000, REACH))
				.unwrap();
		}
		let hour = Duration::from_secs(3_600);
		let (mut most, mut sent) = (0, 0);
		for index in 0..400 {
			let at = ms(1_000 + index * 25);
			let ahead = if far { Duration::ZERO } else { Duration::from_secs(8) };
			let placed = if far && index == 0 { at + hour } else { at };
			let _ = schedule.push(Unit::placed(Pid(5), placed, placed + ahead, unit(5, 5)));
			schedule
				.push(Unit::new(
					Pid(1),
					Timing {
						by: at + ms(100),
						decode: at + ms(101),
					},
					unit(1, 5),
				))
				.unwrap();
			while let Some(slot) = schedule.next(Some(slot(at))).unwrap() {
				sent += slot
					.packets
					.as_chunks::<188>()
					.0
					.iter()
					.filter(|packet| pid(*packet) == Pid(1))
					.count();
			}
			most = most.max(schedule.core.backlog(8192).0);
		}
		assert!(sent > 1_900, "{rate:?}, far {far}: {sent} packets of the other stream");
		assert!(most < 100, "{rate:?}, far {far}: {most} units queued");
	}
}

/// How far ahead of its placement the PTS of a PES can read: half of the 33-bit wrap.
const FAR: Duration = Duration::from_secs(47_721);

/// Every slot laid until nothing is left: its index, whether it flags a jump, and the PIDs in it.
fn lay_all(schedule: &mut Schedule) -> Vec<(u128, bool, Vec<Pid>)> {
	let mut slots = Vec::new();
	while let Some(settled) = schedule.settled(None, false) {
		let slot = schedule.next(None).unwrap().expect("a settled slot is laid");
		assert_eq!(slot.index, settled);
		let packets = slot.packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0;
		slots.push((
			slot.index,
			slot.discontinuity,
			packets.iter().map(|packet| pid(packet)).collect(),
		));
		assert!(slots.len() < 500, "the clock runs on through what the sender declared");
	}
	assert!(schedule.next(None).unwrap().is_none());
	slots
}

/// However far off a sender puts a decode time or a placement, the slots laid follow the media: with
/// nothing left to send, and with a unit behind it on its PID, behind the tables that lead it, or
/// waiting for its decoder buffer. The clock skips what is left out, and flags the jump.
#[test]
fn a_time_hours_off_lays_no_slots_up_to_it() {
	let near = Duration::from_secs(5);
	let second = Duration::from_secs(1);
	let placed = |pid: u8, at, decode, count| Unit::placed(Pid(pid.into()), at, decode, unit(pid, count));
	type Case = (&'static str, bool, Vec<(Unit, bool)>);
	let cases: [Case; 5] = [
		("nothing", false, vec![(placed(7, near, near + FAR, 2), false)]),
		(
			"nothing, timed ahead",
			false,
			vec![(
				Unit::new(
					Pid(7),
					Timing {
						by: near,
						decode: near + FAR,
					},
					unit(7, 2),
				),
				false,
			)],
		),
		(
			"its PID",
			false,
			vec![
				(placed(7, near + FAR, near + FAR, 2), true),
				(placed(7, near + second, near + second, 2), false),
			],
		),
		(
			"tables",
			true,
			vec![
				(placed(7, near + FAR, near + FAR, 2), true),
				(placed(8, near + second, near + second, 2), true),
			],
		),
		(
			"its decoder buffer",
			false,
			vec![
				(placed(9, near, near + FAR, 20), false),
				(placed(9, near + second, near + second + FAR, 20), false),
			],
		),
	];
	for rate in [None, Some(RATE)] {
		for (name, led, units) in &cases {
			let case = format!("{name} at {rate:?}");
			let mut schedule = Schedule::<()>::new(Duration::from_secs(1));
			schedule.set_rate(rate).unwrap();
			schedule.set_clock(Pid(1));
			schedule
				.set_buffer(Pid(9), Buffer::new(2_000_000).with_decoder(5_696, ms(23)))
				.unwrap();
			// The clock starts on a unit of its own.
			let start = Timing { by: near, decode: near };
			schedule.push(Unit::new(Pid(1), start, unit(1, 1))).unwrap();
			if *led {
				schedule.lead(adding(rate, 8));
			}
			let mut sends = BTreeMap::new();
			for (unit, taken) in units {
				assert_eq!(schedule.push(unit.clone()).is_ok(), *taken, "{case}");
				if *taken {
					*sends.entry(unit.pid).or_insert(0) += unit.packets.len() / crate::packet::PACKET_SIZE;
				}
			}
			let slots = lay_all(&mut schedule);
			for (on, count) in sends {
				let sent = slots
					.iter()
					.flat_map(|(.., pids)| pids)
					.filter(|&&pid| pid == on)
					.count();
				assert_eq!(sent, count, "{case}: every packet goes out on PID {on}");
			}
			for pair in slots.windows(2) {
				assert_eq!(pair[1].1, pair[1].0 != pair[0].0 + 1, "{case}: a jump is flagged");
			}
		}
	}
}

/// A receiver may hold AVC for ten seconds before it decodes, so a clock running to a decode time that
/// far off skips nothing.
#[test]
fn a_ten_second_decoder_delay_skips_nothing() {
	for rate in [None, Some(RATE)] {
		let mut schedule = Schedule::<()>::new(Duration::ZERO);
		schedule.set_rate(rate).unwrap();
		schedule.lead(Tables {
			rate,
			..listing(&[(7, 0x1b)])
		});
		let decode = ms(11_000);
		schedule
			.push(Unit::placed(Pid(7), ms(1_000), decode, unit(7, 2)))
			.unwrap();
		let slots = lay_all(&mut schedule);
		assert_eq!(slots.last().unwrap().0, slot(decode));
		assert!(slots.windows(2).all(|pair| pair[1].0 == pair[0].0 + 1), "{rate:?}");
	}
}

/// A rate with no room for the tables beside the clock is refused wherever it comes from, as what is
/// queued would never go out. At the lowest taken, a tail that goes out late still drains.
#[test]
fn the_lowest_rate_drains_what_is_queued() {
	const COUNT: usize = 20;
	assert_eq!(MIN_MUX_RATE, 66_176);
	for rate in [PACKET + 1, MIN_MUX_RATE - 1] {
		let mut schedule = Schedule::<()>::new(ms(500));
		assert!(matches!(schedule.set_rate(Some(rate)), Err(Error::MuxRate(refused)) if refused == rate));
		assert!(schedule.raise_rate(rate).is_err());
		schedule.lead(tables(Some(rate)));
		assert!(matches!(
			schedule.push(Unit::new(Pid(1), timing(3_000), unit(1, 1))),
			Err(Error::MuxRate(_))
		));
	}
	let mut schedule = Schedule::<()>::new(ms(500));
	schedule.set_rate(Some(MIN_MUX_RATE)).unwrap();
	schedule.set_clock(Pid(2));
	schedule.lead(tables(Some(MIN_MUX_RATE)));
	schedule.push(Unit::new(Pid(1), timing(3_000), unit(1, COUNT))).unwrap();
	schedule.set_ended(true);
	let slots = lay_all(&mut schedule);
	let sent = slots
		.iter()
		.flat_map(|(.., pids)| pids)
		.filter(|&&pid| pid == Pid(1))
		.count();
	assert_eq!(sent, COUNT);
	// Four packets a second beside the clock: the two that lead it, and at most as many again of the
	// grid's own.
	assert!(slots.len() <= 10 * (COUNT + 4), "{} slots", slots.len());
}

/// Units due at once take along the tables that hold them back, however many lead them, and the SI on
/// the grid goes whole.
#[test]
fn a_burst_due_at_once_takes_its_tables_along() {
	const UNITS: usize = 20_000;
	const SI: u8 = 0x12;
	let mut schedule = Schedule::<()>::new(Duration::ZERO);
	schedule.set_clock(Pid(1));
	let mut section = unit(SI, 20);
	section[1] |= 0x40;
	schedule
		.set_si((Pid(SI.into()), 0x42), Si::new(section, ms(50)), Duration::ZERO)
		.unwrap();
	// Two versions in turn, so no copy covers the next.
	let versions = [1, 2].map(|version| psi(marked_tables(version, 1), 1));
	for index in 0..UNITS {
		schedule.lead(Tables::new(versions[index % 2].clone(), None));
		schedule.push(Unit::new(Pid(1), timing(1_600), unit(1, 1))).unwrap();
	}
	let mut laid = Vec::new();
	let mut last = None;
	while let Some(slot) = schedule.next(None).unwrap() {
		last = slot.tables.or(last);
		let packets = slot.packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0;
		laid.extend(packets.iter().map(|packet| pid(packet)));
	}
	let count = |on: u16| laid.iter().filter(|&&pid| pid == Pid(on)).count();
	assert_eq!(count(1), UNITS);
	assert_eq!(count(SI.into()) % 20, 0, "whole sections");
	assert_eq!(last, Some(versions[1].clone()), "the last version led is in force");
	let first = |on: u16| laid.iter().position(|&pid| pid == Pid(on)).unwrap();
	assert!(first(100) < first(1), "the tables lead the media they hold back");
}

/// Placed units go out in the order they were pushed though a later one presents sooner, as
/// synchronous metadata's do beside reordered pictures, padded or not.
#[test]
fn placed_units_keep_their_order_whatever_they_present_at() {
	for rate in [None, Some(RATE)] {
		let mut schedule = Schedule::<()>::new(ms(500));
		schedule.set_rate(rate).unwrap();
		for (index, decode) in [120, 280, 200, 160, 240, 440, 360, 320, 400].into_iter().enumerate() {
			let mut packet = unit(7, 1);
			packet[1] |= 0x40;
			packet[4] = index as u8;
			schedule
				.push(Unit::placed(Pid(7), ms(40 + 40 * index as u64), ms(decode), packet))
				.unwrap();
		}
		let mut sent = Vec::new();
		while let Some(slot) = schedule.next(None).unwrap() {
			let packets = slot.packets.as_chunks::<{ crate::packet::PACKET_SIZE }>().0;
			let ours = packets.iter().filter(|packet| pid(*packet) == Pid(7));
			sent.extend(ours.map(|packet| packet[4]));
		}
		assert_eq!(sent, (0..9).collect::<Vec<_>>(), "{rate:?}");
	}
}

/// The PES header [`audio`] writes.
const HEADER: usize = 14;

/// An audio track: the slots each PES has to go out in, a frame's bytes and milliseconds, the
/// frames each PES carries over and over, and when the first decodes.
#[derive(Clone, Debug)]
struct Audio {
	slots: u128,
	frame: usize,
	ms: u64,
	frames: Vec<u64>,
	phase: u64,
	/// The rate its transport buffer drains at.
	drain: u64,
	/// The rate its payload leaves MB at, if it is video.
	leak: Option<u64>,
}

fn tracks() -> impl Strategy<Value = Audio> {
	let frames = proptest::collection::vec(1..6_u64, 1..5);
	(
		prop_oneof![1..5_u128, 5..16_u128],
		100..1_200_usize,
		prop_oneof![Just(24), Just(32), Just(36), 100..500_u64],
		frames,
		0..160_u64,
		prop_oneof![Just(2_000_000), 1_000_000..8_000_000_u64],
		proptest::option::of(1_000_000..8_000_000_u64),
	)
		.prop_map(|(slots, frame, ms, frames, phase, drain, leak)| Audio {
			slots,
			frame,
			ms,
			frames,
			phase,
			drain,
			leak,
		})
}

/// An SI table's packets and how many slots apart its copies go.
type Repeated = Option<(usize, u32)>;

/// A schedule repeating `si`, its tables led with the first unit.
fn audio_schedule(si: Repeated) -> Schedule {
	let mut schedule = Schedule::<()>::new(Duration::from_secs(1));
	if let Some((count, period)) = si {
		let si = Si::new(unit(0x11, count), PCR_INTERVAL * period);
		schedule.set_si((Pid(0x11), 0x42), si, Duration::ZERO).unwrap();
	}
	schedule
}

fn audio_buffer(track: &Audio) -> Buffer {
	let reach = PCR_INTERVAL * (track.slots - 1) as u32;
	Buffer {
		leak: track.leak,
		..Buffer::new(track.drain).with_decoder(1_000_000, reach)
	}
}

/// Lay four seconds of `tracks` out at `rate`, failing on a missed decode time.
fn lay_audio(rate: u64, tracks: &[Audio], si: Repeated) -> Result<()> {
	let mut schedule = audio_schedule(si);
	schedule.set_rate(Some(rate)).unwrap();
	let mut units = Vec::new();
	for (pid, track) in (1..).zip(tracks) {
		let buffer = audio_buffer(track);
		schedule.set_buffer(Pid(pid), buffer).unwrap();
		let mut at = 2_000 + track.phase;
		for &frames in track.frames.iter().cycle() {
			if at > 6_000 {
				break;
			}
			units.push((at, pid, frames as usize * track.frame, buffer));
			at += frames * track.ms;
		}
	}
	units.sort_by_key(|&(at, ..)| at);
	let psi = tables(None).psi;
	let mut led = None;
	for (at, pid, bytes, buffer) in units {
		// The media leads the tables with the first unit of each half second.
		if led.replace(at / 500) != Some(at / 500) {
			schedule.lead(Tables::new(psi.clone(), Some(rate)));
		}
		let mut packets = audio(bytes);
		for packet in packets.as_chunks_mut::<{ crate::packet::PACKET_SIZE }>().0 {
			packet[2] = pid as u8;
		}
		let timing = Timing {
			by: ms(at) - buffer.drain(),
			decode: ms(at),
		};
		schedule.push(Unit::new(Pid(pid), timing, packets))?;
	}
	while schedule.queued() {
		schedule.next(Some(u128::MAX))?;
	}
	Ok(())
}

fn fits(rate: u64, tracks: &[Audio], si: Repeated) -> bool {
	let mut schedule = audio_schedule(si);
	schedule.lead(tables(None));
	let clocked = tracks.len() == 1;
	let demands: Vec<_> = (1..)
		.zip(tracks)
		.map(|(pid, track)| {
			schedule.set_buffer(Pid(pid), audio_buffer(track)).unwrap();
			let pcrs = if clocked { 8 * track.slots as usize } else { 0 };
			let packets = |frames: u64| (HEADER + frames as usize * track.frame + pcrs).div_ceil(PAYLOAD);
			Demand {
				pid: Pid(pid),
				slots: track.slots,
				cycle: (track.frames.iter())
					.map(|&frames| (packets(frames), ms(frames * track.ms)))
					.collect(),
			}
		})
		.collect();
	schedule.fits(rate, &demands, clocked)
}

proptest! {
	#![proptest_config(ProptestConfig::with_cases(256))]

	/// At the lowest rate that fits, which leaves the least to spare, every PES the schedule lays
	/// is out by its decode time.
	#[test]
	fn a_rate_that_fits_misses_no_deadline(
		tracks in proptest::collection::vec(tracks(), 1..7),
		si in proptest::option::of((1..60_usize, 1..40_u32)),
	) {
		let rate = (2..200).map(|packets| packets * PACKET / 2).find(|&rate| fits(rate, &tracks, si));
		if let Some(rate) = rate {
			let laid = lay_audio(rate, &tracks, si);
			prop_assert!(laid.is_ok(), "{rate} b/s: {laid:?}");
		}
	}
}

/// One PES in two slots takes the room of both, less what the tables may.
#[test]
fn a_rate_fits_by_what_the_slots_of_a_pes_hold() {
	let track = |bytes| {
		[Audio {
			slots: 2,
			frame: bytes,
			ms: 160,
			frames: vec![1],
			phase: 0,
			drain: 2_000_000,
			leak: None,
		}]
	};
	// Ten positions: two copies of two table packets, and the end of one before them, leave five
	// for the PES and its PCRs.
	let most = 5 * PAYLOAD - HEADER - 16;
	assert!(fits(5 * PACKET, &track(most), None));
	assert!(!fits(5 * PACKET, &track(most + 1), None));
	// Two copies of an SI packet, one from the period before, take two more.
	assert!(!fits(5 * PACKET, &track(most), Some((1, 40))));
	assert!(fits(6 * PACKET, &track(most), Some((1, 40))));
}

/// Tables that outnumber the positions of a run too short for a PES to be both released and due in it
/// make none late, at a low rate or beside a large SI table.
#[test]
fn a_rate_fits_past_runs_only_tables_overfill() {
	let track = |slots, frame| {
		[Audio {
			slots,
			frame,
			ms: 160,
			frames: vec![1],
			phase: 0,
			drain: 2_000_000,
			leak: None,
		}]
	};
	for (packets, track, si) in [(3, track(4, 300), None), (20, track(8, 4_000), Some((30, 40)))] {
		let rate = packets * PACKET;
		assert!(fits(rate, &track, si), "{packets} packets a slot");
		let laid = lay_audio(rate, &track, si);
		assert!(laid.is_ok(), "{packets} packets a slot: {laid:?}");
	}
}

/// A PES that fills its slot at the pace its transport buffer drains does not fit a rate a little
/// past that, which leaves positions no packet of it may take.
#[test]
fn a_rate_fits_by_what_a_transport_buffer_passes() {
	let track = |slots, frame, ms, frames| Audio {
		slots,
		frame,
		ms,
		frames,
		phase: 0,
		drain: 2_000_000,
		leak: None,
	};
	let tracks = |phase| {
		[
			Audio {
				phase,
				..track(1, 1_139, 36, vec![5])
			},
			Audio {
				phase: 1,
				..track(2, 100, 24, vec![1])
			},
		]
	};
	assert!(lay_audio(36 * PACKET, &tracks(121), None).is_err());
	assert!(!fits(36 * PACKET, &tracks(121), None));
	let rate = (37..)
		.map(|packets| packets * PACKET)
		.find(|&rate| fits(rate, &tracks(0), None));
	let laid = (0..180).try_for_each(|phase| lay_audio(rate.unwrap(), &tracks(phase), None));
	assert!(laid.is_ok(), "{rate:?}: {laid:?}");
}

/// Video's payload leaves MB no faster than Rbx, however fast its transport buffer drains, so a
/// keyframe that takes longer than its slots at that pace fits no rate.
#[test]
fn a_rate_fits_by_what_a_video_buffer_leaks() {
	// Decoding a millisecond past a slot, with 126 ms to go out in: at 20 Mb/s, 315 kB.
	let keyframe = |frame| {
		[Audio {
			slots: 5,
			frame,
			ms: 500,
			frames: vec![1],
			phase: 126,
			drain: 24_000_000,
			leak: Some(20_000_000),
		}]
	};
	for rate in [40_000_000, 200_000_000] {
		assert!(lay_audio(rate, &keyframe(322_000), None).is_err());
		assert!(!fits(rate, &keyframe(322_000), None));
		assert!(fits(rate, &keyframe(300_000), None));
		let laid = lay_audio(rate, &keyframe(300_000), None);
		assert!(laid.is_ok(), "{rate} b/s: {laid:?}");
	}
}

/// Transport buffers drain side by side, so tracks that each wait for their own still fit together.
#[test]
fn a_rate_fits_tracks_that_wait_for_their_buffers_at_once() {
	let track = Audio {
		slots: 1,
		frame: 576,
		ms: 24,
		frames: vec![1],
		phase: 0,
		drain: 2_000_000,
		leak: None,
	};
	let tracks = vec![track; 5];
	for packets in [60, 166, 1_000] {
		let rate = packets * PACKET;
		assert!(fits(rate, &tracks, None), "{packets} packets a slot");
		let laid = lay_audio(rate, &tracks, None);
		assert!(laid.is_ok(), "{packets} packets a slot: {laid:?}");
	}
}

/// Tables led that say nothing else, on a schedule with room for any PES to wait.
fn led_tables() -> Schedule {
	let mut schedule = Schedule::<()>::new(ms(200));
	schedule.lead(tables(None));
	schedule
}

fn demand(slots: u128, cycle: Vec<(usize, Duration)>) -> Demand {
	Demand {
		pid: Pid(1),
		slots,
		cycle,
	}
}

/// A slot whose clock rides no packet of a sparse track still takes a packet for it.
#[test]
fn a_rate_fits_only_with_a_clock_in_every_slot() {
	let schedule = led_tables();
	let sparse = [demand(10, vec![(1, ms(500))])];
	// Ten slots: the PES, a clock in the nine it does not open, and the tables' six copies of two.
	assert!(!schedule.fits(2 * PACKET, &sparse, true));
	assert!(schedule.fits(3 * PACKET, &sparse, true));
	// One that opens each slot needs no other clock: three slots take two copies of the tables, and
	// the end of one before.
	let dense = |count| [demand(3, vec![(count, ms(500))])];
	assert!(schedule.fits(4 * PACKET, &dense(7), true));
	assert!(!schedule.fits(4 * PACKET, &dense(8), true));
	assert!(schedule.fits(4 * PACKET, &dense(4), false));
	assert!(!schedule.fits(4 * PACKET, &dense(5), false));
}

/// A track of fewer packets than slots leaves most clocks to go out alone, which this one misses its
/// decode time over.
#[test]
fn a_rate_fits_a_sparse_track_only_past_its_clocks() {
	let track = [Audio {
		slots: 12,
		frame: 107,
		ms: 32,
		frames: vec![5],
		phase: 126,
		drain: 2_000_000,
		leak: None,
	}];
	let si = Some((7, 38));
	let rate = 5 * PACKET / 2;
	assert!(lay_audio(rate, &track, si).is_err());
	assert!(!fits(rate, &track, si));
	assert!(fits(5 * PACKET, &track, si));
}

/// Past 40 Mb/s, Bsys drains faster and its tables may go out closer together.
#[test]
fn a_rate_fits_the_tables_a_faster_system_buffer_takes() {
	let schedule = led_tables();
	let rate = 200_000_000;
	// A slot takes two copies each of the grid's and those led, two packets apiece.
	let most = (rate / PACKET) as usize - 8;
	assert!(schedule.fits(rate, &[demand(1, vec![(most, ms(500))])], true));
	assert!(!schedule.fits(rate, &[demand(1, vec![(most + 1, ms(500))])], true));
}

/// PESs that decode at once, or nearly, are told apart from ones that fit without stepping through
/// each.
#[test]
fn a_demand_without_end_is_refused_at_once() {
	let schedule = led_tables();
	for until in [Duration::ZERO, Duration::from_nanos(1)] {
		for slots in [1, 40] {
			let demand = demand(slots, vec![(1, until); 1_000]);
			assert!(!schedule.fits(MAX_MUX_RATE, &[demand], true), "{until:?} {slots}");
		}
		let huge = demand(1, vec![(usize::MAX, until); 64]);
		assert!(!schedule.fits(MAX_MUX_RATE, &[huge], true));
	}
}

proptest! {
	/// A demand counts what stepping through its PESs from each of them does.
	#[test]
	fn a_demand_counts_as_its_pess_one_by_one(
		cycle in proptest::collection::vec((0..50_usize, 0..90_u64), 0..6),
		count in 1..=BACKFILL,
		slots in 1..=BACKFILL,
		most in 0..2_000_u128,
	) {
		let demand = demand(slots, cycle.iter().map(|&(packets, until)| (packets, ms(until))).collect());
		let span = PCR_INTERVAL.as_nanos() * (count + 1).saturating_sub(slots);
		let from = |from| {
			let (mut packets, mut at) = (0, 0);
			for &(pes, until) in demand.cycle.iter().cycle().skip(from) {
				if at >= span || packets > most {
					break;
				}
				packets += pes.max(1) as u128;
				at += until.as_nanos();
			}
			packets.min(most + 1)
		};
		let stepped = (0..cycle.len()).map(from).max().unwrap_or(0);
		prop_assert_eq!(engine::demanded(&demand.parts(), count, slots, most), stepped);
	}
}

/// An unpadded slot's order by the definition of smooth weighted round-robin: each turn credits every
/// PID its weight, and the one with the most, or the first of those, pays for the turn. The clock's
/// packet took the first turn. A table goes ahead of the first packet behind it.
fn round_robin(pids: &[u16], clock: u16, system: &[u16], nulls: usize) -> Vec<usize> {
	let none = pids.len();
	let mut tables = VecDeque::new();
	let mut lanes: Vec<(u16, VecDeque<usize>)> = vec![(clock, VecDeque::new())];
	for (at, &pid) in pids.iter().enumerate() {
		if system.contains(&pid) {
			tables.push_back(at);
		} else if let Some((_, lane)) = lanes.iter_mut().find(|(of, _)| *of == pid) {
			lane.push_back(at);
		} else {
			lanes.push((pid, [at].into()));
		}
	}
	lanes.push((0x1fff, vec![none; nulls].into()));
	let mut weights: Vec<i64> = lanes.iter().map(|(_, lane)| lane.len() as i64).collect();
	weights[0] += 1;
	let total: i64 = weights.iter().sum();
	let mut credits = weights.clone();
	credits[0] -= total;
	let mut order = Vec::new();
	for _ in 1..total {
		for (credit, weight) in credits.iter_mut().zip(&weights) {
			*credit += weight;
		}
		let most = *credits.iter().max().unwrap();
		let pick = credits.iter().position(|&credit| credit == most).unwrap();
		credits[pick] -= total;
		let next = lanes[pick].1.pop_front().unwrap();
		while next != none && tables.front().is_some_and(|&table| table < next) {
			order.extend(tables.pop_front());
		}
		order.push(next);
	}
	order.extend(tables);
	order
}

proptest! {
	/// The order of an unpadded slot, whatever its scratch space held before.
	#[test]
	fn an_unpadded_slot_takes_turns(
		pids in proptest::collection::vec(1..7_u16, 0..40),
		clock in 1..8_u16,
		system in proptest::collection::vec(1..7_u16, 0..3),
		nulls in 0..40_usize,
		junk in 0..50_usize,
	) {
		let packets: Vec<u8> = pids.iter().flat_map(|&pid| unit(pid as u8, 1)).collect();
		let mut links = vec![junk; pids.len()];
		let mut lanes = vec![engine::Turns::new(); pids.len() + 2];
		let mut order = vec![junk; pids.len() + nulls];
		for _ in 0..2 {
			engine::arrange(&packets, clock, &system, &mut links, &mut lanes, &mut order);
			prop_assert_eq!(&order, &round_robin(&pids, clock, &system, nulls));
		}
	}
}

/// A PES with no whole slot to go out in cannot be promised one, though a PID that sends none asks
/// for nothing.
#[test]
fn a_pes_without_a_slot_does_not_fit() {
	let schedule = led_tables();
	assert!(!schedule.fits(RATE, &[demand(0, vec![(1, ms(500))])], true));
	assert!(schedule.fits(RATE, &[demand(0, Vec::new())], true));
}

/// What a schedule cannot tell fits does not: a rate it would refuse, before any tables are led, SI
/// sent once a version, or PESs without end.
#[test]
fn an_unknown_demand_does_not_fit() {
	let mut schedule = Schedule::<()>::new(ms(200));
	let demand = |until| Demand {
		pid: Pid(1),
		slots: 1,
		cycle: vec![(1, until)],
	};
	let fits = |schedule: &Schedule, rate, until| schedule.fits(rate, &[demand(until)], true);
	assert!(!fits(&schedule, RATE, ms(100)));
	schedule.lead(tables(None));
	assert!(fits(&schedule, RATE, ms(100)));
	assert!(!fits(&schedule, RATE, Duration::ZERO));
	assert!(!fits(&schedule, MIN_MUX_RATE - 1, ms(100)));
	assert!(!fits(&schedule, MAX_MUX_RATE + 1, ms(100)));
	schedule
		.set_si((Pid(0x14), 0x70), Si::once(unit(0x14, 1)), Duration::ZERO)
		.unwrap();
	assert!(!fits(&schedule, RATE, ms(100)));
}
