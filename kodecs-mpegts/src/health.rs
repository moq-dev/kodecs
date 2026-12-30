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

use crate::clock::{PCR_HZ, Step};
use crate::engine::{self, Continuity, Grid, Health, Progress, Table, Timer};

/// `PAT_error_2` and `PMT_error_2`: each table recurs at least every 0.5 s.
const TABLE_LIMIT: u64 = PCR_HZ / 2;
/// `PTS_error`: 700 ms.
pub(crate) const PTS_LIMIT: u64 = PCR_HZ * 7 / 10;
/// ISO/IEC 13818-1 G.1: sync is lost after two consecutive corrupt sync bytes, and acquired
/// after five consecutive correct ones.
#[cfg(test)]
const SYNC_ACQUIRED: u8 = 5;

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

		let (chain, error) = self.continuity.entry(pid).or_default().observe(pkt);
		if error {
			self.errors.pid(pid).continuity_count_error += 1;
		}
		Continuation::of(chain)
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
				Some(continuity) => Continuation::of(continuity.judge(pkt)),
				None => Continuation::of(Continuity::default().judge(pkt)),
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
		let ahead = self.0.entry(pid);
		let (chain, _) = ahead
			.or_insert_with(|| from.continuity.get(&pid).copied().unwrap_or_default())
			.observe(pkt);
		Continuation::of(chain)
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
	clock: Health,
	/// When the first chunk arrived, which the others are timed from, and the last with its time.
	arrivals: Option<(Instant, Instant, i64)>,
	pat: Timer,
	/// The PMT PIDs the PAT names.
	pmt: FxHashMap<Pid, Timer>,
	/// The PIDs the PMTs name for a clock.
	pcr: BTreeMap<Pid, Progress>,
	/// The elementary streams with a PTS cadence, from their first PTS.
	pts: FxHashMap<Pid, Timer>,
}

impl Default for Health {
	fn default() -> Self {
		Self::new()
	}
}

impl Default for Timer {
	fn default() -> Self {
		Self::new(&Health::new())
	}
}

impl Default for Continuity {
	fn default() -> Self {
		Self::new()
	}
}

impl Default for Grid {
	fn default() -> Self {
		Self::new()
	}
}

/// `to` in nanoseconds since `from`, negative before it.
fn since(from: Instant, to: Instant) -> i64 {
	let nanos = |duration: std::time::Duration| i64::try_from(duration.as_nanos()).unwrap_or(i64::MAX);
	match to.checked_duration_since(from) {
		Some(after) => nanos(after),
		None => nanos(from.saturating_duration_since(to)).saturating_neg(),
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
		let nanos = match self.arrivals {
			// Every packet of a chunk has its arrival.
			Some((_, last, nanos)) if last == at.arrival => nanos,
			arrivals => {
				let first = arrivals.map_or(at.arrival, |(first, ..)| first);
				let nanos = since(first, at.arrival);
				self.arrivals = Some((first, at.arrival, nanos));
				nanos
			}
		};
		self.clock.advance(at.count, nanos);
	}

	/// Every packet the last chunk completed is read. Only a multiplex without a measured rate
	/// advances by arrival, and only here, once a chunk has been read whole: a chunk's own PCR,
	/// tables and PTS answer for its delivery delay first.
	pub fn settle(&mut self) {
		self.clock.settle();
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
		let count = match engine::table(pkt, pid == Pid::PAT) {
			Table::Occurs => timer.restart(&self.clock, TABLE_LIMIT),
			Table::Wrong => 1,
			Table::Other => 0,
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
		let multiple = self.pcr.len() > 1;
		// A clock that never ran, or stopped, leaves the reading to one that runs.
		let idle = (self.reference().and_then(|pid| self.pcr.get(&pid))).is_none_or(|clock| clock.idle(&self.clock));
		let Some(progress) = self.pcr.get_mut(&pid) else {
			return;
		};
		let (repeated, discontinuous) = progress.grade(&mut self.clock, pid.as_u16(), step, multiple, idle, rate);
		errors.count(pid, u64::from(repeated), |pid| &mut pid.pcr_repetition_error);
		errors.count(pid, u64::from(discontinuous), |pid| {
			&mut pid.pcr_discontinuity_indicator_error
		});
	}

	/// The PAT names `pid` for a PMT, first overdue 0.5 s from now.
	pub fn name_table(&mut self, pid: Pid) {
		self.pmt.entry(pid).or_insert_with(|| Timer::new(&self.clock));
	}

	/// No program's PMT is on `pid` any more.
	pub fn drop_table(&mut self, pid: Pid, errors: &mut Errors) {
		if let Some(timer) = self.pmt.remove(&pid) {
			let late = timer.late(&self.clock, TABLE_LIMIT);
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
			let late = progress.share(&self.clock);
			errors.count(other, u64::from(late), |pid| &mut pid.pcr_repetition_error);
		}
		let shared = !self.pcr.is_empty();
		self.pcr
			.entry(pid)
			.or_insert_with(|| Progress::new(&self.clock, shared));
	}

	/// No PMT names `pids` for a clock any more. Another clock takes over the reading at its next PCR.
	pub fn drop_clocks(&mut self, pids: &[Pid], errors: &mut Errors) {
		// Removing a clock never tightens the limit on an interval already in progress.
		for &pid in pids {
			if let Some(progress) = self.pcr.remove(&pid) {
				let late = u64::from(progress.lapsed(&self.clock));
				errors.count(pid, late, |pid| &mut pid.pcr_repetition_error);
			}
		}
	}

	/// The PID whose clock the reading follows.
	pub fn reference(&self) -> Option<Pid> {
		self.clock.reference().map(Pid)
	}

	/// An elementary stream with a PTS cadence started a PES that carries one.
	pub fn pts(&mut self, pid: Pid, errors: &mut Errors) {
		let timer = self.pts.entry(pid).or_insert_with(|| Timer::new(&self.clock));
		let late = timer.restart(&self.clock, PTS_LIMIT);
		errors.count(pid, late, |pid| &mut pid.pts_error);
	}

	/// `pid` ended or changed route: stop grading its PTS until it has one.
	pub fn drop_pts(&mut self, pid: Pid, errors: &mut Errors) {
		if let Some(timer) = self.pts.remove(&pid) {
			let late = timer.late(&self.clock, PTS_LIMIT);
			errors.count(pid, late, |pid| &mut pid.pts_error);
		}
	}

	/// Count what has run out since each timer last restarted into `errors`, a copy.
	pub fn report(&self, errors: &mut Errors) {
		errors.pat_error += self.pat.late(&self.clock, TABLE_LIMIT);
		for (&pid, timer) in &self.pmt {
			errors.count(pid, timer.late(&self.clock, TABLE_LIMIT), |pid| &mut pid.pmt_error);
		}
		for (&pid, progress) in &self.pcr {
			let late = u64::from(progress.lapsed(&self.clock));
			errors.count(pid, late, |pid| &mut pid.pcr_repetition_error);
		}
		for (&pid, timer) in &self.pts {
			errors.count(pid, timer.late(&self.clock, PTS_LIMIT), |pid| &mut pid.pts_error);
		}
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
struct Sync(Grid);

#[expect(
	clippy::arithmetic_side_effects,
	reason = "at most one error per counter per u64 packet number"
)]
impl Sync {
	fn routed(&mut self, buf: &[u8], at: usize, errors: &mut Errors) {
		let slips = self.0.routed(buf, at);
		errors.sync_byte_error += slips.bytes;
		errors.ts_sync_loss += slips.losses;
	}

	/// Held packets are graded when they route.
	fn drained(&mut self, buf: &[u8], off: usize, errors: &mut Errors) {
		let slips = self.0.drained(buf, off);
		errors.sync_byte_error += slips.bytes;
		errors.ts_sync_loss += slips.losses;
	}
}

/// What one packet says about the bytes already accumulated for its PID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Continuation {
	/// A retransmission, which may refresh PCR/OPCR. Ignore it entirely to avoid duplicate bytes.
	Duplicate,
	/// Contiguous with the previous payload packet, or without a payload of its own. The counter of
	/// a packet without one is graded, but says nothing of the bytes on either side: a payload lost
	/// before it is [`Continuation::Broken`] at the next payload.
	Contiguous,
	/// A counter gap before a payload, or a declared discontinuity. Whatever was accumulating for this PID is
	/// lost, but this packet's own payload is intact and still worth routing.
	Broken,
	/// The demodulator flagged this packet corrupt. The partial is lost like [`Continuation::Broken`], and
	/// so is the packet: nothing in it can be trusted.
	Corrupt,
}

impl Continuation {
	fn of(chain: engine::Chain) -> Self {
		match chain {
			engine::Chain::Contiguous => Self::Contiguous,
			engine::Chain::Corrupt => Self::Corrupt,
			engine::Chain::Broken => Self::Broken,
			engine::Chain::Duplicate => Self::Duplicate,
		}
	}

	pub(crate) fn chain(self) -> engine::Chain {
		match self {
			Self::Contiguous => engine::Chain::Contiguous,
			Self::Corrupt => engine::Chain::Corrupt,
			Self::Broken => engine::Chain::Broken,
			Self::Duplicate => engine::Chain::Duplicate,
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
	/// A payload-less packet with another counter is one, once however often it recurs before the
	/// next payload, and that payload is not a second if it follows on that counter.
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
