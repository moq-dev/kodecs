use std::collections::HashMap;
use std::time::{Duration, Instant};

use proptest::prelude::*;

use crate::Pid;
use crate::demux::Demux;
use crate::health::{Errors, PidErrors};
use crate::mux_rate::Verdict;
use crate::packet::{TsPacket, VersionNumber};
use crate::psi::{Association, Es, Pat, Pmt, encode_pat, encode_pmt};
use crate::write::{NULL_PACKET, adaptation_packet, section_packets};

const MS: u64 = 27_000;
const PMT: Pid = Pid(0x1000);
const CLOCK: Pid = Pid(0x1ff);
const VIDEO: Pid = Pid(0x100);

/// An input arriving packet by packet, one chunk each.
struct Feed {
	demux: Demux,
	counters: HashMap<Pid, u8>,
	version: VersionNumber,
	start: Instant,
	/// Milliseconds since `start`.
	now: u64,
}

impl Feed {
	fn new() -> Self {
		let start = Instant::now();
		let mut demux = Demux::new(false);
		// The framer locks onto a packet that another follows.
		demux.push(&[NULL_PACKET; 2].concat(), start.into());
		while demux.next().unwrap().is_some() {}
		demux.drain();
		Self {
			demux,
			counters: HashMap::new(),
			version: VersionNumber::default(),
			start,
			now: 0,
		}
	}

	fn packet(&mut self, mut pkt: TsPacket) {
		if pkt[3] & 0x10 != 0 && pkt != NULL_PACKET {
			let counter = self.counters.entry(Pid::of(&pkt)).or_default();
			pkt[3] = pkt[3] & 0xf0 | *counter;
			*counter = (*counter + 1) & 0x0f;
		}
		let arrival = self.start + Duration::from_millis(self.now);
		self.demux.push(&pkt, arrival.into());
		assert!(self.demux.next().unwrap().is_some());
		self.demux.drain();
	}

	fn table(&mut self, on: Pid, section: &[u8]) {
		let mut packets = Vec::new();
		section_packets(&mut packets, on, section, false).unwrap();
		for pkt in packets.as_chunks().0 {
			self.packet(*pkt);
		}
	}

	/// A new PAT of `programs`, by number and PMT PID.
	fn pat(&mut self, programs: &[(u16, Pid)]) {
		self.version.increment();
		let programs = programs.iter().map(|&(program_number, pmt_pid)| Association {
			program_number,
			pmt_pid,
		});
		let pat = Pat {
			transport_stream_id: 1,
			programs: programs.collect(),
		};
		self.table(Pid::PAT, &encode_pat(&pat, self.version).unwrap());
	}

	fn pmt(&mut self, on: Pid, program_number: u16, clock: Pid, streams: &[Pid]) {
		self.version.increment();
		let section = pmt(program_number, clock, streams, self.version);
		self.table(on, &section);
	}

	fn pcr(&mut self, on: Pid, ms: u64) {
		self.packet(adaptation_packet(on, Some(ms * MS)));
	}

	fn error(&self, on: Pid) -> PidErrors {
		self.demux.errors().pids().get(&on).copied().unwrap_or_default()
	}
}

fn pmt(program_number: u16, clock: Pid, streams: &[Pid], version: VersionNumber) -> Vec<u8> {
	let streams = streams.iter().map(|&pid| Es {
		stream_type: 0x1b,
		pid,
		descriptors: Vec::new(),
	});
	let pmt = Pmt {
		program_number,
		pcr_pid: Some(clock),
		program_info: Vec::new(),
		streams: streams.collect(),
	};
	encode_pmt(&pmt, version).unwrap().to_vec()
}

/// Without a measured rate the clock falls back to arrival. Jitter in when chunks arrive does not
/// accumulate past the PCR.
#[test]
fn arrival_jitter_does_not_accumulate_on_the_health_clock() {
	let mut feed = Feed::new();
	feed.pat(&[(1, PMT)]);
	feed.pmt(PMT, 1, CLOCK, &[]);
	for i in 0..=30 {
		feed.now = i * 50 + if i % 2 == 0 { 0 } else { 30 };
		feed.pcr(CLOCK, i * 50);
	}
	// 1.5 s, less than the third half second is out.
	assert_eq!(feed.demux.errors().totals().pat_error, 2);
	assert_eq!(feed.error(PMT).pmt_error, 2);
	assert_eq!(feed.error(CLOCK).pcr_repetition_error, 0);
}

/// An input read all at once is timed by its PCR alone, from the first step on.
#[test]
fn every_pcr_step_advances_the_health_clock() {
	let mut feed = Feed::new();
	feed.pat(&[(1, PMT)]);
	feed.pmt(PMT, 1, CLOCK, &[]);
	for (ms, late) in [(0, 0), (400, 0), (600, 1), (1_001, 2)] {
		feed.pcr(CLOCK, ms);
		assert_eq!(feed.demux.errors().totals().pat_error, late, "at {ms} ms");
		assert_eq!(feed.error(PMT).pmt_error, late, "at {ms} ms");
	}
}

/// Arrivals out of order restart a timer no earlier than what is already graded.
#[test]
fn an_early_arrival_counts_no_outage_twice() {
	let mut feed = Feed::new();
	feed.pat(&[(1, PMT)]);
	feed.now = 1_000;
	feed.packet(NULL_PACKET);
	assert_eq!(feed.demux.errors().totals().pat_error, 1);
	feed.now = 400;
	feed.pat(&[(1, PMT)]);
	assert_eq!(feed.demux.errors().totals().pat_error, 1);
}

#[test]
fn discontinuity_without_pcr_does_not_hide_its_absence() {
	let mut feed = Feed::new();
	feed.pat(&[(1, PMT)]);
	feed.pmt(PMT, 1, CLOCK, &[]);
	let mut flag = adaptation_packet(CLOCK, None);
	flag[5] |= 0x80;
	for ms in [50, 100, 150, 201] {
		feed.now = ms;
		feed.packet(flag);
	}
	assert_eq!(feed.error(CLOCK).pcr_repetition_error, 1);
}

/// On a constant rate the packets time what the PCR no longer does, however they arrive.
#[test]
fn a_constant_rate_times_a_stalled_clock_by_its_packets() {
	let mut feed = Feed::new();
	feed.pat(&[(1, PMT)]);
	feed.pmt(PMT, 1, CLOCK, &[]);
	for i in 0..=60 {
		feed.pcr(CLOCK, i * 40);
		for _ in 0..39 {
			feed.packet(NULL_PACKET);
		}
	}
	assert!(feed.demux.clock(CLOCK).unwrap().rate().is_some());
	assert_eq!(feed.error(CLOCK).pcr_repetition_error, 0);
	let before = feed.demux.errors().totals().pat_error;
	for _ in 0..1_000 {
		feed.packet(NULL_PACKET);
	}
	assert_eq!(feed.error(CLOCK).pcr_repetition_error, 1);
	assert_eq!(feed.demux.errors().totals().pat_error, before + 2);
}

/// What programs share is counted once, and every program's own is counted.
#[test]
fn a_shared_pid_is_counted_once() {
	let other = Pid(0x1fe);
	let mut feed = Feed::new();
	feed.pat(&[(1, PMT), (2, PMT), (3, Pid(0x1001))]);
	feed.pmt(PMT, 1, CLOCK, &[VIDEO]);
	feed.pmt(PMT, 2, CLOCK, &[VIDEO]);
	feed.pmt(Pid(0x1001), 3, other, &[]);
	let mut bad = pmt(1, CLOCK, &[VIDEO], VersionNumber::default());
	*bad.last_mut().unwrap() ^= 1;
	feed.table(PMT, &bad);
	assert_eq!(feed.demux.crc_errors().iter().collect::<Vec<_>>(), [(&PMT, &1)]);
	feed.pcr(CLOCK, 0);
	feed.pcr(other, 0);
	feed.demux.pts(VIDEO);
	feed.demux.pts(VIDEO);
	feed.now = 750;
	feed.packet(NULL_PACKET);
	for clock in [CLOCK, other] {
		assert_eq!(feed.error(clock).pcr_repetition_error, 1, "{clock}");
	}
	for table in [PMT, Pid(0x1001)] {
		assert_eq!(feed.error(table).pmt_error, 1, "{table}");
	}
	assert_eq!(feed.error(VIDEO).pts_error, 1);

	// Until the last program using it leaves.
	feed.pat(&[(2, PMT)]);
	feed.now += 1_000;
	feed.packet(NULL_PACKET);
	assert_eq!(feed.error(PMT).pmt_error, 3);
	assert_eq!(feed.error(VIDEO).pts_error, 2);
	assert_eq!(feed.error(Pid(0x1001)).pmt_error, 1, "no longer named");
}

/// A stream is timed from its first PTS until it restarts or no PMT lists it.
#[test]
fn only_a_listed_stream_that_spoke_owes_a_pts() {
	let ends: [fn(&mut Feed); 3] = [
		|feed| feed.demux.restart(VIDEO),
		|feed| feed.pmt(PMT, 1, CLOCK, &[]),
		|feed| feed.pat(&[]),
	];
	for end in ends {
		let mut feed = Feed::new();
		feed.demux.pts(VIDEO);
		feed.pat(&[(1, PMT)]);
		feed.pmt(PMT, 1, CLOCK, &[VIDEO]);
		feed.now = 1_000;
		feed.packet(NULL_PACKET);
		assert_eq!(feed.error(VIDEO).pts_error, 0, "nothing heard");
		feed.demux.pts(VIDEO);
		feed.now = 2_000;
		feed.packet(NULL_PACKET);
		assert_eq!(feed.error(VIDEO).pts_error, 1);
		end(&mut feed);
		assert_eq!(feed.error(VIDEO).pts_error, 1, "what ran out stays counted");
		feed.now = 4_000;
		feed.packet(NULL_PACKET);
		assert_eq!(feed.error(VIDEO).pts_error, 1);
	}
}

/// When the clock the checks run on stops or its program leaves, another's takes over.
#[test]
fn a_running_clock_takes_over_from_one_that_stopped() {
	let other = Pid(0x1fe);
	for leaves in [false, true] {
		let mut feed = Feed::new();
		feed.pat(&[(1, PMT), (2, Pid(0x1001))]);
		feed.pmt(PMT, 1, CLOCK, &[]);
		feed.pmt(Pid(0x1001), 2, other, &[]);
		feed.pcr(CLOCK, 0);
		feed.pcr(other, 70_000);
		if leaves {
			feed.pat(&[(2, Pid(0x1001))]);
		} else {
			// Only arrival tells that it stopped, on an input of no constant rate.
			feed.now = 200;
		}
		for i in 1..=30 {
			feed.pcr(other, 70_000 + i * 50);
		}
		assert_eq!(feed.error(other).pcr_repetition_error, 0);
		assert!(feed.demux.errors().totals().pat_error >= 2, "leaves: {leaves}");
	}
}

/// A program's clock carries on when its PMT names another PID, one that has run before too.
#[test]
fn a_program_reads_on_from_another_clock() {
	let other = Pid(0x1fe);
	let mut feed = Feed::new();
	feed.pat(&[(1, PMT)]);
	let (mut clock, mut ms, mut read) = (CLOCK, 0, 0);
	for turn in 0..4 {
		feed.pmt(PMT, 1, clock, &[]);
		for _ in 0..500 {
			feed.pcr(clock, ms);
			for _ in 0..3 {
				feed.packet(NULL_PACKET);
			}
			ms += 40;
			let now = feed.demux.clock(clock).unwrap().elapsed();
			assert!((read..=read + 51 * MS).contains(&now), "turn {turn}: {read} to {now}");
			read = now;
		}
		clock = if clock == CLOCK { other } else { CLOCK };
	}
	// Each move is timed by its packets, the PMT's own among them.
	assert!(read.abs_diff((ms - 40) * MS) <= 30 * MS, "{read}");
}

/// A single program switching PCR PIDs never has two clocks timing each other.
#[test]
fn a_lone_replacement_clock_owes_its_first_pcr_within_100_ms() {
	let other = Pid(0x1fe);
	let mut feed = Feed::new();
	feed.pat(&[(1, PMT)]);
	feed.pmt(PMT, 1, CLOCK, &[]);
	feed.pcr(CLOCK, 0);
	feed.pmt(PMT, 1, other, &[]);
	feed.now = 150;
	feed.packet(NULL_PACKET);
	feed.pcr(other, 150);
	assert_eq!(feed.error(other).pcr_repetition_error, 1);
}

/// On input read at once, another clock that runs on tells that the one followed stopped.
#[test]
fn a_stopped_clock_does_not_stop_the_checks() {
	let other = Pid(0x1fe);
	let mut feed = Feed::new();
	feed.pat(&[(1, PMT), (2, Pid(0x1001))]);
	feed.pmt(PMT, 1, CLOCK, &[]);
	feed.pmt(Pid(0x1001), 2, other, &[]);
	feed.pcr(CLOCK, 0);
	for i in 0..=100 {
		feed.pcr(other, i * 50);
	}
	assert_eq!(feed.error(CLOCK).pcr_repetition_error, 1);
	assert_eq!(feed.error(other).pcr_repetition_error, 0);
	assert!(feed.demux.errors().totals().pat_error >= 9);
}

/// Clocks slower than the limit do not take the reading from each other and so stop it.
#[test]
fn sparse_clocks_keep_the_checks_running() {
	let other = Pid(0x1fe);
	for theirs in [40, 120, 300] {
		let mut feed = Feed::new();
		feed.pat(&[(1, PMT), (2, Pid(0x1001))]);
		feed.pmt(PMT, 1, CLOCK, &[]);
		feed.pmt(Pid(0x1001), 2, other, &[]);
		for ms in 0..=10_100 {
			if ms % 120 == 0 {
				feed.pcr(CLOCK, ms);
			}
			if ms >= 10 && (ms - 10) % theirs == 0 {
				feed.pcr(other, ms);
			}
		}
		let errors = feed.demux.errors();
		assert!((19..=20).contains(&errors.totals().pat_error), "{theirs}: {errors:?}");
		assert_eq!(errors.pids()[&PMT].pmt_error, errors.totals().pat_error, "{theirs}");
	}
}

/// Clocks that keep within the limit are not late for when the others' PCRs come.
#[test]
fn clocks_in_time_do_not_fail_each_other() {
	let other = Pid(0x1fe);
	for (ours, theirs, from) in [(80, 95, 70), (99, 100, 98), (40, 99, 30), (99, 20, 1), (100, 100, 99)] {
		let mut feed = Feed::new();
		feed.pat(&[(1, PMT), (2, Pid(0x1001))]);
		feed.pmt(PMT, 1, CLOCK, &[]);
		feed.pmt(Pid(0x1001), 2, other, &[]);
		for ms in 0..5_000 {
			if ms % ours == 0 {
				feed.pcr(CLOCK, ms);
			}
			if ms >= from && (ms - from) % theirs == 0 {
				feed.pcr(other, ms);
			}
		}
		for clock in [CLOCK, other] {
			assert_eq!(
				feed.error(clock).pcr_repetition_error,
				0,
				"{clock}: {ours} {theirs} {from}"
			);
		}
	}
}

/// The PAT leaves one clock between its PCRs at 70 and 165 ms. On input read at once, the
/// health clock read 0 at the first and already reads 160 when the other program leaves.
#[test]
fn a_surviving_clock_keeps_its_limit_until_its_next_pcr() {
	let other = Pid(0x1fe);
	let mut feed = Feed::new();
	feed.pat(&[(1, PMT), (2, Pid(0x1001))]);
	feed.pmt(PMT, 1, CLOCK, &[]);
	feed.pmt(Pid(0x1001), 2, other, &[]);
	feed.pcr(CLOCK, 0);
	feed.pcr(other, 70);
	feed.pcr(CLOCK, 80);
	feed.pcr(CLOCK, 160);
	feed.pat(&[(2, Pid(0x1001))]); // At 161 ms.
	feed.packet(NULL_PACKET); // Follow the PAT.
	assert_eq!(feed.error(other).pcr_repetition_error, 0);
	feed.pcr(other, 165);
	assert_eq!(feed.error(other).pcr_repetition_error, 0);

	// The next interval is timed on the survivor alone, with arrival measuring its silence.
	for (silent, late) in [(100, 0), (101, 1)] {
		feed.now = silent;
		feed.packet(NULL_PACKET);
		assert_eq!(feed.error(other).pcr_repetition_error, late);
	}
}

/// A PMT switches to the other program's clock. Repeating its frozen value cannot restart
/// the shared interval, which still runs out after 200 ms.
#[test]
fn a_silent_surviving_clock_still_runs_out() {
	let other = Pid(0x1fe);
	let mut feed = Feed::new();
	feed.pat(&[(1, PMT), (2, Pid(0x1001))]);
	feed.pmt(Pid(0x1001), 2, other, &[]);
	feed.pcr(other, 0);
	feed.pmt(PMT, 1, CLOCK, &[]);
	feed.pcr(CLOCK, 0);
	feed.pmt(PMT, 1, other, &[]);
	feed.pcr(other, 0);
	for (silent, late) in [(200, 0), (201, 1)] {
		feed.now = silent;
		feed.packet(NULL_PACKET);
		assert_eq!(feed.error(other).pcr_repetition_error, late);
	}
}

/// Clocks one PAT drops together are graded alike: the last to go is not held to the tighter limit
/// of a lone clock.
#[test]
fn clocks_dropped_together_are_graded_alike() {
	let other = Pid(0x1fe);
	for (silent, late) in [(150, 0), (250, 1)] {
		let mut feed = Feed::new();
		feed.pat(&[(1, PMT), (2, Pid(0x1001))]);
		feed.pmt(PMT, 1, CLOCK, &[]);
		feed.pmt(Pid(0x1001), 2, other, &[]);
		feed.pcr(CLOCK, 0);
		feed.pcr(other, 0);
		feed.now = silent;
		feed.packet(NULL_PACKET);
		feed.pat(&[]);
		// The PAT is followed as the next packet is read.
		feed.packet(NULL_PACKET);
		for clock in [CLOCK, other] {
			assert_eq!(
				feed.error(clock).pcr_repetition_error,
				late,
				"{clock} after {silent} ms"
			);
		}
	}
}

/// A clock a program left, and comes back to, is not charged the time the program spent elsewhere.
#[test]
fn a_clock_that_stood_still_is_charged_nothing_for_it() {
	let other = Pid(0x1fe);
	let mut feed = Feed::new();
	feed.pat(&[(1, PMT)]);
	let mut ms = 0;
	// Ten times as many packets a second on the other clock.
	for (clock, nulls, pcrs) in [(CLOCK, 1, 100), (other, 19, 500), (CLOCK, 1, 100)] {
		feed.pmt(PMT, 1, clock, &[]);
		for _ in 0..pcrs {
			feed.pcr(clock, ms);
			let now = feed.demux.clock(clock).unwrap().elapsed() / MS;
			assert!(now.abs_diff(ms) <= 100, "{now} at {ms} ms");
			for _ in 0..nulls {
				feed.packet(NULL_PACKET);
			}
			ms += 40;
		}
	}
}

/// A rate the multiplex turned out not to have does not come back with another clock.
#[test]
fn a_seeded_rate_disproved_stays_gone() {
	let mut feed = Feed::new();
	feed.demux = std::mem::take(&mut feed.demux).with_rate(Some(1_000_000));
	feed.pat(&[(1, PMT)]);
	feed.pmt(PMT, 1, CLOCK, &[]);
	for i in 0..200 {
		feed.pcr(CLOCK, i * 40);
		for _ in 0..(i / 10 % 3) * 20 {
			feed.packet(NULL_PACKET);
		}
	}
	assert_eq!(feed.demux.clock(CLOCK).unwrap().rate(), None);
	feed.pcr(Pid(0x1fe), 0);
	let clock = feed.demux.clock(Pid(0x1fe)).unwrap();
	assert_eq!((clock.rate(), clock.verdict()), (None, Verdict::Variable));
}

/// A window that measures a variable rate leaves the checks on arrival, as before it: packets alone
/// time nothing, and a PCR that stops is counted.
#[test]
fn a_measured_variable_rate_stays_on_arrival_timing() {
	let mut feed = Feed::new();
	feed.pat(&[(1, PMT)]);
	feed.pmt(PMT, 1, CLOCK, &[]);
	for i in 0..=60 {
		feed.now = i * 50;
		for _ in 0..if i % 2 == 0 { 10 } else { 60 } {
			feed.packet(NULL_PACKET);
		}
		feed.pcr(CLOCK, i * 50);
	}
	assert_eq!(feed.demux.clock(CLOCK).unwrap().verdict(), Verdict::Variable);
	for _ in 0..10_000 {
		feed.packet(NULL_PACKET);
	}
	feed.now = 3_010;
	feed.packet(NULL_PACKET);
	assert_eq!(feed.error(CLOCK).pcr_repetition_error, 0);
	feed.now = 3_200;
	feed.packet(NULL_PACKET);
	assert_eq!(feed.error(CLOCK).pcr_repetition_error, 1);
}

/// A PMT on the PID of one program is that program's, whatever number it states.
#[test]
fn a_pmt_that_states_another_program_is_followed() {
	let mut feed = Feed::new();
	feed.pat(&[(1, PMT)]);
	feed.pmt(PMT, 2, CLOCK, &[VIDEO]);
	feed.pcr(CLOCK, 0);
	feed.pcr(CLOCK, 150);
	assert_eq!(feed.error(CLOCK).pcr_repetition_error, 1);

	// Unless its own comes too: the other is of a program the PAT does not list.
	let other = Pid(0x1fe);
	feed.pmt(PMT, 1, CLOCK, &[VIDEO]);
	feed.pmt(PMT, 2, other, &[]);
	feed.pcr(other, 0);
	feed.pcr(other, 150);
	assert_eq!(feed.error(other).pcr_repetition_error, 0);
}

/// A PAT the caller refuses changes nothing.
#[test]
fn a_refused_pat_leaves_the_programs_in_force() {
	for refused in [false, true] {
		let mut feed = Feed::new();
		feed.pat(&[(1, PMT)]);
		feed.pmt(PMT, 1, CLOCK, &[VIDEO]);
		feed.pat(&[(2, Pid(0x1001))]);
		if refused {
			feed.demux.refuse_pat();
		}
		feed.pcr(CLOCK, 0);
		feed.pcr(CLOCK, 700);
		assert_eq!(feed.error(PMT).pmt_error, u64::from(refused));
		assert_eq!(feed.error(CLOCK).pcr_repetition_error, u64::from(refused));
	}
}

#[derive(Clone, Copy, Debug)]
enum Act {
	Wait(u64),
	Pat(u8),
	Pmt(u8, u8, u8),
	Pcr(u8, u64),
	Pts(u8),
	Restart(u8),
	Null(u8),
}

fn act() -> impl Strategy<Value = Act> {
	prop_oneof![
		3 => (0..900u64).prop_map(Act::Wait),
		1 => (0..4u8).prop_map(Act::Pat),
		2 => (0..2u8, 0..2u8, 0..4u8).prop_map(|(program, clock, streams)| Act::Pmt(program, clock, streams)),
		6 => (0..2u8, prop_oneof![9 => 0..150u64, 1 => 0..20_000u64]).prop_map(|(clock, by)| Act::Pcr(clock, by)),
		3 => (0..2u8).prop_map(Act::Pts),
		1 => (0..2u8).prop_map(Act::Restart),
		1 => (1..50u8).prop_map(Act::Null),
	]
}

proptest! {
	/// An interval that ran out stays counted, whatever ends or restarts its timer after.
	#[test]
	fn a_count_never_falls(acts in prop::collection::vec(act(), 1..80)) {
		let pmts = [PMT, Pid(0x1001)];
		let clocks = [CLOCK, Pid(0x1fe)];
		let streams = [VIDEO, Pid(0x101)];
		let some = |of: &[Pid; 2], bits: u8| -> Vec<Pid> {
			(0..2).filter(|bit| bits >> bit & 1 != 0).map(|bit| of[bit]).collect()
		};
		let mut feed = Feed::new();
		feed.pat(&[(1, pmts[0]), (2, pmts[1])]);
		let mut pcrs = [0u64; 2];
		let mut before = Errors::default();
		for act in acts {
			match act {
				Act::Wait(ms) => feed.now += ms,
				Act::Pat(bits) => {
					let listed = some(&pmts, bits);
					let programs: Vec<_> = listed.iter().map(|&on| (on.as_u16() - PMT.as_u16() + 1, on)).collect();
					feed.pat(&programs);
				}
				Act::Pmt(program, clock, bits) => {
					let on = pmts[usize::from(program)];
					feed.pmt(on, u16::from(program) + 1, clocks[usize::from(clock)], &some(&streams, bits));
				}
				Act::Pcr(clock, by) => {
					let clock = usize::from(clock);
					pcrs[clock] += by;
					feed.pcr(clocks[clock], pcrs[clock]);
				}
				Act::Pts(stream) => feed.demux.pts(streams[usize::from(stream)]),
				Act::Restart(stream) => feed.demux.restart(streams[usize::from(stream)]),
				Act::Null(count) => (0..count).for_each(|_| feed.packet(NULL_PACKET)),
			}
			let errors = feed.demux.errors();
			prop_assert!(errors.totals().pat_error >= before.totals().pat_error, "{act:?}");
			for (pid, was) in before.pids() {
				let is = errors.pids().get(pid).copied().unwrap_or_default();
				prop_assert!(
					is.pmt_error >= was.pmt_error
						&& is.pcr_repetition_error >= was.pcr_repetition_error
						&& is.pcr_discontinuity_indicator_error >= was.pcr_discontinuity_indicator_error
						&& is.pts_error >= was.pts_error,
					"{act:?} on {pid}: {was:?} to {is:?}"
				);
			}
			before = errors;
		}
	}
}

#[test]
fn a_shared_table_becoming_sole_restarts_program_number_matching() {
	let mut feed = Feed::new();
	let other = Pid(0x1fe);
	feed.pat(&[(1, PMT)]);
	feed.pmt(PMT, 1, CLOCK, &[VIDEO]);
	feed.pat(&[(1, PMT), (2, PMT)]);
	feed.pmt(PMT, 3, other, &[]);
	assert!(
		feed.demux.clock(other).is_none(),
		"a shared PID requires an exact match"
	);
	feed.pat(&[(1, PMT)]);
	feed.pmt(PMT, 3, other, &[]);
	assert!(
		feed.demux.clock(other).is_some(),
		"a sole program again accepts a different number"
	);
}
