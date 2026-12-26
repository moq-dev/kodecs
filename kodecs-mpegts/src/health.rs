//! The ETSI TR 101 290 checks for transport streams.
//!
//! Counters only, at the fixed limits of TR 101 290 V1.4.1: nothing here decides what is
//! published, and nothing is configured. A [`Demux`](crate::demux::Demux) grades every packet once,
//! however many programs read it, and [`Demux::errors`](crate::demux::Demux::errors) is the only
//! count. The clock and whatever joins sections or PES take its continuity verdict, so they cannot
//! disagree with the counter about which packets broke a chain.
//!
//! Intervals run on one health clock for the multiplex, which grades the encoder's insertion: a
//! program's PCR summed step by step, which the 33-bit wrap, a signalled reset or one corrupt value
//! cannot jump, carried between PCRs by each packet's place in the multiplex at the rate the
//! PCR measured. A stalled or absent PCR therefore cannot hide missing tables or PTS while the
//! multiplex runs on, however the input is batched. Where no constant rate is measured, the
//! clock falls back to arrival, read once per input chunk; there it grades ingestion. A fully
//! stopped input advances nothing until it resumes, when the PCR's own step counts an encoder
//! outage, and neither EOF nor a timer adds time.

use std::collections::BTreeMap;

use crate::Pid;
use rustc_hash::FxHashMap;
use std::time::Instant;

use super::mux_rate::{MAX_INTERVAL, PACKET_BITS};
use super::psi::{PAT_TABLE_ID, PMT_TABLE_ID};
use crate::clock::{PCR_HZ, Step};
use crate::packet::{Payload, discontinuity_indicator, payload};

/// `PAT_error_2` and `PMT_error_2`: each table recurs at least every 0.5 s.
const TABLE_LIMIT: u64 = PCR_HZ / 2;
/// `PCR_repetition_error` and `PCR_discontinuity_indicator_error`: 100 ms. The 40 ms limit
/// left TS 101 154 in 2005.
const PCR_LIMIT: u64 = PCR_HZ / 10;
/// `PTS_error`: 700 ms.
pub(crate) const PTS_LIMIT: u64 = PCR_HZ * 7 / 10;
/// ISO/IEC 13818-1 G.1: sync is lost after two consecutive corrupt sync bytes, and acquired
/// after five consecutive correct ones.
const SYNC_LOST: u8 = 2;
const SYNC_ACQUIRED: u8 = 5;
const SYNC_BYTE: u8 = 0x47;

/// What was counted, the per-PID checks by PID.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Errors {
	ts_sync_loss: u64,
	sync_byte_error: u64,
	pat_error: u64,
	pids: BTreeMap<Pid, PidErrors>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
/// TR 101 290 counters for one PID.
pub struct PidErrors {
	/// Packets with a continuity error.
	pub continuity_count_error: u64,
	/// Packets marked with the transport error indicator.
	pub transport_error: u64,
	/// Missed or malformed PMT occurrences.
	pub pmt_error: u64,
	/// Excessive intervals between PCRs.
	pub pcr_repetition_error: u64,
	/// Unsignalled jumps of the PCR.
	pub pcr_discontinuity_indicator_error: u64,
	/// Missed PTS intervals.
	pub pts_error: u64,
}

impl Errors {
	/// All per-PID counters, including table and clock PIDs.
	pub fn pids(&self) -> &BTreeMap<Pid, PidErrors> {
		&self.pids
	}

	/// Transport-wide counters, summing each PID once.
	pub fn totals(&self) -> Totals {
		let sum = |field: fn(&PidErrors) -> u64| self.pids.values().map(field).fold(0, u64::saturating_add);
		Totals {
			ts_sync_loss: self.ts_sync_loss,
			sync_byte_error: self.sync_byte_error,
			pat_error: self.pat_error,
			continuity_count_error: sum(|pid| pid.continuity_count_error),
			transport_error: sum(|pid| pid.transport_error),
			pmt_error: sum(|pid| pid.pmt_error),
			pcr_repetition_error: sum(|pid| pid.pcr_repetition_error),
			pcr_discontinuity_indicator_error: sum(|pid| pid.pcr_discontinuity_indicator_error),
			pts_error: sum(|pid| pid.pts_error),
		}
	}

	fn pid(&mut self, pid: Pid) -> &mut PidErrors {
		self.pids.entry(pid).or_default()
	}

	/// Add `count` to one of `pid`'s checks, leaving a PID with nothing to count out.
	fn count(&mut self, pid: Pid, count: u64, check: impl Fn(&mut PidErrors) -> &mut u64) {
		if count > 0 {
			let check = check(self.pid(pid));
			*check = check.saturating_add(count);
		}
	}
}

/// The TR 101 290 checks that read packets alone: sync and per-PID continuity. One per input,
/// however many programs read it. A [`Demux`](crate::demux::Demux) keeps one; use it directly only
/// where no `Demux` reads the packets.
#[derive(Default)]
pub struct Multiplex {
	errors: Errors,
	sync: Sync,
	/// Per PID, every PID but the null PID. The 13-bit PID bounds what hostile input can collide.
	continuity: FxHashMap<Pid, Continuity>,
}

impl Multiplex {
	/// Accumulated transport errors.
	pub fn errors(&self) -> &Errors {
		&self.errors
	}

	/// Where the checks timed on the same input count too.
	pub(crate) fn errors_mut(&mut self) -> &mut Errors {
		&mut self.errors
	}

	/// The framer found a packet at `at` in `buf`. Checks every sync byte position up to it.
	pub(crate) fn routed(&mut self, buf: &[u8], at: usize) {
		self.sync.routed(buf, at, &mut self.errors);
	}

	/// Grade the sync positions before `off` and carry the grid into the retained bytes.
	pub(crate) fn drained(&mut self, buf: &[u8], off: usize) {
		self.sync.drained(buf, off, &mut self.errors);
	}

	/// Grade one packet's continuity, and say what it means for the bytes already accumulated
	/// for its PID.
	///
	/// A packet with `transport_error_indicator` set counts `Transport_error` and nothing else:
	/// TR 101 290 derives no further error from it.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "at most one error per counter per u64 packet number"
	)]
	pub fn packet(&mut self, pkt: &[u8; crate::packet::PACKET_SIZE]) -> Continuation {
		let pid = Pid::of(pkt);
		if pkt[1] & 0x80 != 0 {
			self.errors.pid(pid).transport_error += 1;
		}
		// The null PID's counter is undefined (ISO/IEC 13818-1 2.4.3.3).
		if pid == Pid::NULL {
			return Continuation::Contiguous;
		}

		let continuity = self.continuity.entry(pid).or_default();
		let continuation = continuity.observe(pkt);
		match continuation {
			// ISO/IEC 13818-1 2.4.3.3 permits one duplicate; a third copy is an error.
			Continuation::Duplicate if continuity.repeats > 1 => {
				self.errors.pid(pid).continuity_count_error += 1;
			}
			Continuation::Broken if !discontinuity_indicator(pkt) => {
				self.errors.pid(pid).continuity_count_error += 1;
			}
			_ => {}
		}
		continuation
	}

	/// `pid` changed route: forget the chain behind it, so the new route's first packet is not
	/// judged against bytes it never accumulated. Drop whatever was accumulating on it too: the
	/// next packet no longer says whether it follows on.
	pub fn restart(&mut self, pid: Pid) {
		self.continuity.remove(&pid);
	}

	/// What [`Self::packet`] would say of `pkt` were it next, counting and recording nothing.
	pub(crate) fn peek(&self, pkt: &[u8; crate::packet::PACKET_SIZE]) -> Continuation {
		match Pid::of(pkt) {
			Pid::NULL => Continuation::Contiguous,
			pid => match self.continuity.get(&pid) {
				Some(continuity) => continuity.judge(pkt),
				None => Continuity::default().judge(pkt),
			},
		}
	}
}

/// Continuity read ahead of a [`Multiplex`], which stays as it is: each PID's chain is copied
/// from it when its first packet is read.
#[derive(Default)]
pub(crate) struct Lookahead(FxHashMap<Pid, Continuity>);

impl Lookahead {
	/// Judge `pkt`, the next after those read so far.
	pub fn packet(&mut self, from: &Multiplex, pkt: &[u8; crate::packet::PACKET_SIZE]) -> Continuation {
		let pid = Pid::of(pkt);
		if pid == Pid::NULL {
			return Continuation::Contiguous;
		}
		self.0
			.entry(pid)
			.or_insert_with(|| from.continuity.get(&pid).cloned().unwrap_or_default())
			.observe(pkt)
	}

	/// [`Multiplex::restart`], for what is read ahead alone.
	pub fn restart(&mut self, pid: Pid) {
		self.0.insert(pid, Continuity::default());
	}
}

/// Where a packet sits in the input, for the health clock.
#[derive(Clone, Copy, Debug)]
pub(crate) struct At {
	/// Packets framed through it, every PID and null stuffing included.
	pub count: u64,
	/// When the input chunk that completed it arrived.
	pub arrival: Instant,
}

/// The table, PCR and PTS intervals of a multiplex, on its health clock.
///
/// An interval that ran out is counted when its timer restarts or the counts are read, whichever
/// comes first, so a packet costs nothing for those it does not touch.
#[derive(Default)]
pub(crate) struct Intervals {
	clock: Clock,
	pat: Timer,
	/// The PMT PIDs the PAT names.
	pmt: FxHashMap<Pid, Timer>,
	/// The PIDs the PMTs name for a clock.
	pcr: BTreeMap<Pid, Progress>,
	/// The elementary streams with a PTS cadence, from their first PTS.
	pts: FxHashMap<Pid, Timer>,
}

/// How the PCR on one clock PID advances.
struct Progress {
	/// The health clock at the last advancing PCR, or when the PID was named.
	last: u64,
	/// Another clock was present during this interval, even if it has since left.
	shared_interval: bool,
	/// A missing PCR counts once until its value advances or a flagged PCR resets it.
	missing: bool,
	/// Whether a PCR arrived since the PID was named, for the next to be graded against.
	started: bool,
	/// How far its PCR ran, in ticks, from its first after the PCR numbered [`Clock::beats`] of the
	/// one followed.
	ran: (u64, u64),
}

impl Progress {
	/// With several clocks the reading may stand still between another clock's PCRs, themselves
	/// up to one limit apart. Silence is then certain only past twice the limit. An arriving
	/// PCR is still graded on its own value against the single limit.
	fn lapsed(&self, now: u64) -> bool {
		let limit = if self.shared_interval { 2 * PCR_LIMIT } else { PCR_LIMIT };
		!self.missing && now.saturating_sub(self.last) > limit
	}
}

#[expect(
	clippy::arithmetic_side_effects,
	reason = "counters advance at most once per packet or expired interval"
)]
impl Intervals {
	/// The input reached the packet at `at`. A later chunk starting means the earlier one was read
	/// whole, so it is graded at its arrival.
	pub fn advance(&mut self, at: At) {
		if let Some(read) = self.clock.read
			&& at.arrival > read.arrival
		{
			self.settle();
		}
		self.clock.anchor.get_or_insert((0, at));
		self.clock.read = Some(at);
	}

	/// Every packet the last chunk completed is read. Only a multiplex without a measured rate
	/// advances by arrival, and only here, once a chunk has been read whole: a chunk's own PCR,
	/// tables and PTS answer for its delivery delay first.
	pub fn settle(&mut self) {
		if let Some(read) = self.clock.read {
			self.clock.settled = self.clock.settled.max(Some(read.arrival));
		}
	}

	/// Time the table a packet on the PAT's PID or one the PAT names carries. A corrupt packet or a
	/// duplicate feeds no check.
	pub fn table(
		&mut self,
		pid: Pid,
		pkt: &[u8; crate::packet::PACKET_SIZE],
		continuation: Continuation,
		errors: &mut Errors,
	) {
		if matches!(continuation, Continuation::Corrupt | Continuation::Duplicate) {
			return;
		}
		let timer = match pid {
			Pid::PAT => &mut self.pat,
			_ => match self.pmt.get_mut(&pid) {
				Some(timer) => timer,
				None => return,
			},
		};
		let count = match section_start(pkt) {
			_ if pkt[3] & 0xc0 != 0 => 1,
			Some(PAT_TABLE_ID) if pid == Pid::PAT => timer.restart(&self.clock, TABLE_LIMIT),
			// Nothing but a PAT belongs on PID 0, while other tables may share a PMT's PID.
			Some(_) if pid == Pid::PAT => 1,
			Some(PMT_TABLE_ID) => timer.restart(&self.clock, TABLE_LIMIT),
			_ => 0,
		};
		match pid {
			Pid::PAT => errors.pat_error += count,
			_ => errors.count(pid, count, |pid| &mut pid.pmt_error),
		}
	}

	/// `PCR_repetition_error` and `PCR_discontinuity_indicator_error` on a PCR of `pid` that moved
	/// its clock by `step`, and the progression the health clock follows. `rate` is what the
	/// multiplex measures on that clock.
	///
	/// On values alone a run of missing PCRs and an unsignalled jump are the same difference,
	/// so one forward difference over 100 ms counts under both. A backward one counts only as
	/// a discontinuity. The interval across a packet that sets `discontinuity_indicator` is
	/// dropped from both (ISO/IEC 13818-1 2.4.3.4), and the wrap is modular. An outage already
	/// counted is not counted again when the PCR returns.
	pub fn pcr(&mut self, pid: Pid, step: Step, rate: Option<u64>, errors: &mut Errors) {
		let graded = self.clock.graded();
		let shared_interval = self.pcr.len() > 1;
		// A clock that never ran, or stopped, leaves the reading to one that runs.
		let idle = (self.clock.pid.and_then(|pid| self.pcr.get(&pid)))
			.is_none_or(|clock| !clock.started || clock.missing || clock.lapsed(graded));
		let Some(progress) = self.pcr.get_mut(&pid) else {
			return;
		};
		if progress.lapsed(graded) {
			errors.pid(pid).pcr_repetition_error += 1;
			progress.missing = true;
		}
		let step = match std::mem::replace(&mut progress.started, true) {
			true => step,
			false => Step::Start,
		};
		// Nothing else may tell that the clock followed stopped, on input read faster than it was
		// sent. The step its last PCR fell in says nothing.
		if progress.ran.0 != self.clock.beats {
			progress.ran = (self.clock.beats, 0);
		} else if let Step::Forward(step) = step
			&& step <= MAX_INTERVAL
		{
			progress.ran.1 += step;
		}
		let idle = idle || progress.ran.1 > PCR_LIMIT;
		let forward = match step {
			// A frozen value is no progress.
			Step::Frozen => return,
			Step::Start => None,
			Step::Forward(step) => {
				if step > PCR_LIMIT {
					let errors = errors.pid(pid);
					errors.pcr_repetition_error += u64::from(!progress.missing);
					errors.pcr_discontinuity_indicator_error += 1;
				}
				Some(step).filter(|&step| step <= MAX_INTERVAL)
			}
			Step::Back => {
				errors.pid(pid).pcr_discontinuity_indicator_error += 1;
				None
			}
		};
		let outage = std::mem::take(&mut progress.missing);
		if idle {
			self.clock.pid = Some(pid);
		}
		progress.shared_interval = shared_interval;
		progress.last = match self.clock.pid == Some(pid) {
			true => self.clock.pcr(pid, forward, outage, rate),
			false => self.clock.now(),
		};
	}

	/// The PAT names `pid` for a PMT, first overdue 0.5 s from now.
	pub fn name_table(&mut self, pid: Pid) {
		let last = self.clock.now();
		self.pmt.entry(pid).or_insert(Timer { last });
	}

	/// No program's PMT is on `pid` any more.
	pub fn drop_table(&mut self, pid: Pid, errors: &mut Errors) {
		if let Some(timer) = self.pmt.remove(&pid) {
			let late = timer.late(self.clock.graded(), TABLE_LIMIT);
			errors.count(pid, late, |pid| &mut pid.pmt_error);
		}
	}

	/// A PMT names `pid` for its program's clock.
	pub fn name_clock(&mut self, pid: Pid, errors: &mut Errors) {
		// Count what ran out before the second clock widens the first clock's limit.
		if self.pcr.len() == 1
			&& let Some((&other, progress)) = self.pcr.iter_mut().next()
			&& other != pid
		{
			if progress.lapsed(self.clock.graded()) {
				errors.count(other, 1, |pid| &mut pid.pcr_repetition_error);
				progress.missing = true;
			}
			progress.shared_interval = true;
		}
		let last = self.clock.now();
		let shared_interval = !self.pcr.is_empty();
		self.pcr.entry(pid).or_insert(Progress {
			last,
			shared_interval,
			missing: false,
			started: false,
			ran: (self.clock.beats, 0),
		});
	}

	/// No PMT names `pids` for a clock any more. Another clock takes over the reading at its next PCR.
	pub fn drop_clocks(&mut self, pids: &[Pid], errors: &mut Errors) {
		// Removing a clock never tightens the limit on an interval already in progress.
		let graded = self.clock.graded();
		for &pid in pids {
			if let Some(progress) = self.pcr.remove(&pid) {
				let late = u64::from(progress.lapsed(graded));
				errors.count(pid, late, |pid| &mut pid.pcr_repetition_error);
			}
		}
	}

	/// The PID whose clock the reading follows.
	pub fn reference(&self) -> Option<Pid> {
		self.clock.pid
	}

	/// An elementary stream with a PTS cadence started a PES that carries one.
	pub fn pts(&mut self, pid: Pid, errors: &mut Errors) {
		let last = self.clock.now();
		let timer = self.pts.entry(pid).or_insert(Timer { last });
		let late = timer.restart(&self.clock, PTS_LIMIT);
		errors.count(pid, late, |pid| &mut pid.pts_error);
	}

	/// `pid` ended or changed route: stop grading its PTS until it has one.
	pub fn drop_pts(&mut self, pid: Pid, errors: &mut Errors) {
		if let Some(timer) = self.pts.remove(&pid) {
			let late = timer.late(self.clock.graded(), PTS_LIMIT);
			errors.count(pid, late, |pid| &mut pid.pts_error);
		}
	}

	/// Count what has run out since each timer last restarted into `errors`, a copy.
	pub fn report(&self, errors: &mut Errors) {
		let graded = self.clock.graded();
		errors.pat_error += self.pat.late(graded, TABLE_LIMIT);
		for (&pid, timer) in &self.pmt {
			errors.count(pid, timer.late(graded, TABLE_LIMIT), |pid| &mut pid.pmt_error);
		}
		for (&pid, progress) in &self.pcr {
			let late = u64::from(progress.lapsed(graded));
			errors.count(pid, late, |pid| &mut pid.pcr_repetition_error);
		}
		for (&pid, timer) in &self.pts {
			errors.count(pid, timer.late(graded, PTS_LIMIT), |pid| &mut pid.pts_error);
		}
	}
}

/// The multiplex's health clock: the PCR progression of one program, carried between PCRs by the
/// multiplex.
///
/// On a multiplex whose rate the PCR has measured as constant, each packet past the
/// last PCR adds its time at that rate, which speaks for the encoder's insertion however the
/// input was batched or delayed on its way. Without a measured rate, before the first window
/// completes, on VBR input, or after the PCR breaks, the clock advances by arrival instead,
/// only when a chunk has been read whole: ingestion, upstream delays included. The reading
/// never runs back, and a PCR that catches up adds nothing twice.
#[derive(Default)]
struct Clock {
	/// The PID it follows, and the one its anchor is a PCR of.
	pid: Option<Pid>,
	anchored: Option<Pid>,
	/// How many PCRs it has followed.
	beats: u64,
	/// What it read when the anchor last moved, in 27 MHz ticks since the first packet read.
	floor: u64,
	/// The reading at the last PCR, or the first packet or a reset, and where that sat in the
	/// input.
	anchor: Option<(u64, At)>,
	/// The latest packet read.
	read: Option<At>,
	/// The latest arrival read whole.
	settled: Option<Instant>,
	/// The multiplex rate measured through the anchor.
	rate: Option<u64>,
}

#[expect(
	clippy::arithmetic_side_effects,
	reason = "u128 covers u64 packet and clock deltas scaled to ticks, nanoseconds or bits at a positive measured rate"
)]
impl Clock {
	/// The reading at the latest packet, its chunk read whole through `arrival`.
	fn reading(&self, arrival: Option<Instant>) -> u64 {
		let (Some((ticks, from)), Some(read)) = (self.anchor, self.read) else {
			return self.floor;
		};
		let elapsed = match self.rate {
			Some(rate) => {
				let packets = read.count.saturating_sub(from.count);
				(u128::from(packets) * u128::from(PACKET_BITS) * u128::from(PCR_HZ) / u128::from(rate)) as u64
			}
			None => arrival.map_or(0, |arrival| {
				(arrival.duration_since(from.arrival).as_nanos() * u128::from(PCR_HZ) / 1_000_000_000) as u64
			}),
		};
		self.floor.max(ticks.saturating_add(elapsed))
	}

	/// Through when the input is graded.
	fn graded(&self) -> u64 {
		self.reading(self.settled)
	}

	/// When the latest packet occurred, as if its chunk had been read whole. Never before
	/// [`graded`](Self::graded), whatever order the arrivals come in.
	fn now(&self) -> u64 {
		self.reading(self.settled.max(self.read.map(|read| read.arrival)))
	}

	/// The PCR at the packet just read, on `pid`, advanced by `step` ticks, or restarted. Returns
	/// the reading there.
	fn pcr(&mut self, pid: Pid, step: Option<u64>, outage: bool, rate: Option<u64>) -> u64 {
		self.beats += 1;
		let extends = self.anchored.replace(pid) == Some(pid);
		let step = step.filter(|_| extends);
		let source = self.anchor.map_or(0, |(ticks, _)| ticks) + step.unwrap_or(0);
		self.floor = self.graded().max(source);
		// Ordinary jitter must not accumulate into extra PCR time. Only a counted outage or
		// a clock reset restarts the PCR timeline at the reading.
		let reading = if outage || step.is_none() { self.floor } else { source };
		self.anchor = self.read.map(|read| (reading, read));
		self.rate = rate;
		reading
	}
}

/// The table_id of the first section a PSI packet starts, if it starts one.
fn section_start(pkt: &[u8; crate::packet::PACKET_SIZE]) -> Option<u8> {
	if pkt[1] & 0x40 == 0 {
		return None;
	}
	let Payload::Bytes(payload) = payload(pkt) else {
		return None;
	};
	let pointer = usize::from(*payload.first()?);
	payload.get(1 + pointer).copied().filter(|&table_id| table_id != 0xff)
}

/// When a table or a PTS last occurred, on the health clock.
#[derive(Clone, Copy, Default)]
struct Timer {
	last: u64,
}

impl Timer {
	/// How many times `limit` ran out since by `now`, so an outage counts once per limit it lasts
	/// rather than once in all.
	#[expect(clippy::arithmetic_side_effects, reason = "limit is a positive TR 101 290 interval")]
	fn late(&self, now: u64, limit: u64) -> u64 {
		now.saturating_sub(self.last).saturating_sub(1) / limit
	}

	/// It occurred at the packet just read. Returns how many times `limit` ran out before.
	fn restart(&mut self, clock: &Clock, limit: u64) -> u64 {
		let late = self.late(clock.graded(), limit);
		self.last = clock.now();
		late
	}
}

/// `TS_sync_loss` and `Sync_byte_error`, on a grid of its own.
///
/// The importer's framer re-scans at the first byte that is not a sync byte, which is right
/// for routing and wrong for grading: ISO/IEC 13818-1 G.1 keeps striding on the old grid, and
/// only declares sync lost after two corrupt sync bytes in a row. So this follows the grid
/// the framer last locked, checks every position on it whether or not a packet was routed
/// from there, and adopts the framer's next lock once it has lost its own.
#[derive(Default)]
struct Sync {
	/// The next sync byte position on the grid, relative to the importer's buffer. `None`
	/// until the framer locks, and again after sync is lost.
	next: Option<usize>,
	acquired: bool,
	/// Consecutive correct sync bytes while acquiring, or corrupt ones while acquired.
	run: u8,
}

#[expect(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	reason = "the sync grid advances by one packet within the demux buffer, dropping only the walked prefix"
)]
impl Sync {
	fn routed(&mut self, buf: &[u8], at: usize, errors: &mut Errors) {
		self.walk(buf, at, errors);
		match self.next {
			// A packet on the grid.
			Some(next) if next == at => {
				self.byte(true, errors);
				self.next = Some(at + crate::packet::PACKET_SIZE);
			}
			// The framer locked another phase. The grid runs on into this packet's payload,
			// where it is checked when the bytes are walked.
			Some(_) => {}
			None => {
				self.next = Some(at + crate::packet::PACKET_SIZE);
				self.byte(true, errors);
			}
		}
	}

	fn drained(&mut self, buf: &[u8], off: usize, errors: &mut Errors) {
		// Held packets are graded when they route.
		self.walk(buf, off, errors);
		self.next = self.next.map(|next| next - off);
	}

	/// Check every grid position before `end`.
	fn walk(&mut self, buf: &[u8], end: usize, errors: &mut Errors) {
		while let Some(next) = self.next
			&& next < end
		{
			self.next = Some(next + crate::packet::PACKET_SIZE);
			self.byte(buf[next] == SYNC_BYTE, errors);
		}
	}

	fn byte(&mut self, good: bool, errors: &mut Errors) {
		if self.acquired {
			if good {
				self.run = 0;
				return;
			}
			errors.sync_byte_error += 1;
			self.run += 1;
			if self.run >= SYNC_LOST {
				errors.ts_sync_loss += 1;
				self.acquired = false;
				self.run = 0;
				self.next = None;
			}
		} else if good {
			self.run += 1;
			if self.run >= SYNC_ACQUIRED {
				self.acquired = true;
				self.run = 0;
			}
		} else {
			self.run = 0;
			self.next = None;
		}
	}
}

/// Whether one PID's TS packets are still an unbroken chain, for whoever is accumulating
/// bytes out of them.
///
/// A [`Multiplex`] keeps the only one per PID, and every reassembler on the PID takes its
/// verdict: a section and a PES are equally meaningless when spliced onto bytes that didn't
/// follow them, and `Continuity_count_error` counts the same breaks.
#[derive(Clone, Default)]
struct Continuity {
	/// Last continuity_counter, which advances only on packets carrying payload.
	last_cc: Option<u8>,
	/// Last payload packet, to identify ISO 13818-1 retransmissions.
	last_pkt: Option<[u8; 188]>,
	/// Copies of `last_pkt` since it arrived.
	repeats: u8,
}

/// What one packet says about the bytes already accumulated for its PID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Continuation {
	/// A retransmission, which may refresh PCR/OPCR. Ignore it entirely to avoid duplicate bytes.
	Duplicate,
	/// Contiguous with the previous payload packet.
	Contiguous,
	/// A counter gap or a declared discontinuity. Whatever was accumulating for this PID is
	/// lost, but this packet's own payload is intact and still worth routing.
	Broken,
	/// The demodulator flagged this packet corrupt. The partial is lost like [`Continuation::Broken`], and
	/// so is the packet: nothing in it can be trusted.
	Corrupt,
}

/// Whether two packets differ only in the clock fields a retransmission may refresh.
#[expect(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	reason = "PCR and OPCR occupy fixed six-byte fields inside a 188-byte packet"
)]
fn is_duplicate(last: &[u8; 188], pkt: &[u8; 188]) -> bool {
	if last == pkt {
		return true;
	}

	// A refreshed clock requires the same adaptation-field shape in both packets. Comparing
	// through the flags byte also pins the PID, payload-unit start, counter, length, and every
	// other header bit before any bytes are ignored.
	let afc = (last[3] >> 4) & 0x3;
	if afc & 0x2 == 0 || last[..6] != pkt[..6] {
		return false;
	}

	let af_len = last[4] as usize;
	let flags = last[5];
	let clock_len = usize::from(flags & 0x10 != 0) * 6 + usize::from(flags & 0x08 != 0) * 6;
	let clock_end = 6 + clock_len;
	let adaptation_end = 5 + af_len;
	if clock_len == 0 || clock_end > adaptation_end || adaptation_end > last.len() {
		return false;
	}

	last[clock_end..] == pkt[clock_end..]
}

impl Continuity {
	/// Classify one 188-byte packet and take it into the chain.
	fn observe(&mut self, pkt: &[u8; 188]) -> Continuation {
		let continuation = self.judge(pkt);
		let (afc, cc) = ((pkt[3] >> 4) & 0x3, pkt[3] & 0x0f);
		match continuation {
			// Forgetting the counter keeps the next clean packet from also looking like a gap.
			Continuation::Corrupt => {
				self.last_cc = None;
				self.last_pkt = None;
			}
			Continuation::Duplicate => self.repeats = self.repeats.saturating_add(1),
			// Only payload packets advance the counter, so this is the one place it moves.
			_ if afc & 0x1 != 0 => {
				self.last_cc = Some(cc);
				self.last_pkt = Some(*pkt);
				self.repeats = 0;
			}
			Continuation::Broken => {
				// On a gap, resynchronize here so the next payload does not count it again.
				self.last_cc = (!discontinuity_indicator(pkt)).then_some(cc);
				self.last_pkt = None;
			}
			// Adaptation-only packets repeat the current value.
			Continuation::Contiguous if afc == 2 => self.last_cc = Some(cc),
			Continuation::Contiguous => {}
		}
		continuation
	}

	/// Classify one 188-byte packet were it next, leaving the chain as it is.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "the continuity counter is a four-bit field"
	)]
	fn judge(&self, pkt: &[u8; 188]) -> Continuation {
		// transport_error_indicator: the demodulator flagged this packet as corrupt, so its
		// payload can't be trusted (and only a PAT or PMT has its CRC-32 checked).
		if pkt[1] & 0x80 != 0 {
			return Continuation::Corrupt;
		}

		let (afc, cc) = ((pkt[3] >> 4) & 0x3, pkt[3] & 0x0f);
		// The counter this packet carries if it follows on: a payload packet advances it, an
		// adaptation-only one repeats it, and the reserved control carries neither.
		let next = match afc {
			0 => None,
			2 => self.last_cc,
			_ => self.last_cc.map(|last| (last + 1) & 0x0f),
		};
		// A retransmission repeats the counter, and so does a loss of exactly 15 packets.
		// Only the bytes tell them apart, which is why the counter alone can't decide: taking
		// every repeat for a duplicate would carry a partial straight across that loss and
		// join it to unrelated bytes.
		if afc & 0x1 != 0 && self.last_pkt.as_ref().is_some_and(|last| is_duplicate(last, pkt)) {
			return Continuation::Duplicate;
		}
		// A discontinuity can ride on an adaptation-only packet, and it counts just the same.
		match discontinuity_indicator(pkt) || next.is_some_and(|next| cc != next) {
			true => Continuation::Broken,
			false => Continuation::Contiguous,
		}
	}
}

/// Transport-wide TR 101 290 counters. PAT and PMT CRC failures are counted separately.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Totals {
	/// 1.1 `TS_sync_loss`: sync lost after two consecutive corrupt sync bytes on the packet
	/// grid, and acquired again after five correct ones (ISO/IEC 13818-1 G.1).
	pub ts_sync_loss: u64,
	/// 1.2 `Sync_byte_error`: a byte other than 0x47 where the grid expects a sync byte, while
	/// in sync.
	pub sync_byte_error: u64,
	/// 1.3 `PAT_error_2`: each 0.5 s of health clock without a PAT section on PID 0, and each
	/// packet on PID 0 that is scrambled or starts a section other than a PAT.
	pub pat_error: u64,
	/// 1.4 `Continuity_count_error`, on every PID but the null PID: a counter gap, or a third
	/// copy of a packet. A gap declared by `discontinuity_indicator`, the one duplicate ISO/IEC
	/// 13818-1 2.4.3.3 permits, and a payload-less packet repeating its counter are not errors.
	/// A loss of exactly 16 packets leaves the counter in step, and only a byte comparison
	/// tells a loss of 15 from a duplicate, so the count is a floor.
	pub continuity_count_error: u64,
	/// 1.5 `PMT_error_2`: each 0.5 s of health clock without a PMT section on a PMT PID the
	/// PAT names, and each scrambled packet on one.
	pub pmt_error: u64,
	/// 2.1 `Transport_error`: packets with `transport_error_indicator` set, on any PID. Such a
	/// packet counts nothing else.
	pub transport_error: u64,
	/// 2.3a `PCR_repetition_error`: consecutive PCR values more than 100 ms apart, or no
	/// advancing PCR for over 100 ms of health clock, counted once until the PCR advances.
	/// When several clocks time each other, the silence limit rises to 200 ms. A clock left
	/// alone keeps that limit until an advancing or resetting PCR starts its next interval.
	/// The health clock follows the PCR and, across a stall, the packets the multiplex carries
	/// at the constant rate the PCR measured, so it grades the encoder's insertion however the
	/// input is batched. Without a measured rate it falls back to arrival, read once per input
	/// chunk, which includes upstream delays. A PCR-bearing signalled discontinuity resets the
	/// outage, and its PCR value difference is not graded.
	pub pcr_repetition_error: u64,
	/// 2.3b `PCR_discontinuity_indicator_error`: consecutive PCR values outside 0 to 100 ms
	/// apart, backwards included, without `discontinuity_indicator`. On values a run of missing
	/// PCRs and an unsignalled jump are the same difference, so a forward step over 100 ms
	/// counts here and as a repetition error both.
	pub pcr_discontinuity_indicator_error: u64,
	/// 2.5 `PTS_error`: each 700 ms of health clock without a PTS on an elementary stream
	/// that has carried one. Verbatim streams are not graded: SCTE-35 and subtitles have no
	/// cadence to hold.
	pub pts_error: u64,
}
#[cfg(test)]
mod test;
