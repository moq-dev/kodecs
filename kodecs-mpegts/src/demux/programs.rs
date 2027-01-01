//! The programs a multiplex carries, with their clocks and the TR 101 290 checks timed on them.

use std::collections::BTreeMap;
use std::time::Instant;

use rustc_hash::FxHashMap;

use crate::Pid;
use crate::clock::{Pcr, ProgramClock};
use crate::engine::{self, Change, OutOfMemory, Routes};
use crate::error::{Error, Result};
use crate::health::{At, Continuation, Errors, Intervals};
use crate::mux_rate::Verdict;
use crate::packet::{PatReader, PmtReader, TsPacket};
use crate::psi::{PatUpdate, Pmt};

/// What the PAT and the PMTs say of the multiplex. Whoever reads the packets keeps the counts, so
/// that every check adds to the same ones.
#[derive(Default)]
pub(super) struct Programs {
	/// Packets read so far.
	count: u64,
	intervals: Intervals,
	routes: Routes,
	/// One section reader per PMT PID, however many programs share it.
	tables: FxHashMap<Pid, PmtReader>,
	/// A PAT read but not yet followed, in case the caller refuses it.
	pending: Option<Vec<[u16; 2]>>,
	/// Scratch for the elementary PIDs of one PMT.
	streams: Vec<u16>,
	/// PSI sections dropped for a bad CRC, by PID.
	crc_errors: BTreeMap<Pid, u64>,
	/// The warnings of them, for the PAT and for every PMT together, so a PAT that keeps moving its
	/// PMTs to other PIDs starts no burst of its own.
	pat_warnings: WarnLimit,
	pmt_warnings: WarnLimit,
	/// When the last packet arrived.
	arrival: Option<Instant>,
	/// The clock of each PID that has carried a PCR, so a program whose PMT comes later starts from
	/// what it has counted, and of each a PMT named. The 13-bit PID namespace bounds it.
	clocks: FxHashMap<Pid, ProgramClock>,
	/// What was known of the multiplex rate before, which each clock starts from.
	pub verdict: Verdict,
	/// A table was only partly read or followed for want of memory, so nothing more can be read.
	failed: bool,
}

impl Default for Routes {
	fn default() -> Self {
		Self::new()
	}
}

/// Holds a warning a sender can set off with every packet to one a minute.
#[derive(Default)]
struct WarnLimit {
	last: Option<Instant>,
	suppressed: u64,
}

impl WarnLimit {
	/// Count `events` at `now`. Returns how many before them went unlogged since the last warning if it
	/// is time for another, which logs one of them and leaves the rest to the next.
	fn record(&mut self, events: u64, now: Instant) -> Option<u64> {
		let elapsed = self.last.map(|last| now.saturating_duration_since(last).as_secs());
		let (remaining, report) = engine::warning(self.suppressed, events, elapsed);
		self.suppressed = remaining;
		if report.is_some() {
			self.last = Some(now);
		}
		report
	}
}

impl Programs {
	/// The input reached the packet at `at`.
	pub fn advance(&mut self, at: At) {
		self.count = at.count;
		self.arrival = Some(at.arrival);
		self.intervals.advance(at);
	}

	/// Every packet of the input so far is read.
	pub fn settle(&mut self) {
		self.intervals.settle();
	}

	/// Take the clock break and the PCR a packet carries. `at` says where it was, for any PCR.
	pub fn pcr(
		&mut self,
		pkt: &TsPacket,
		continuation: Continuation,
		at: impl FnOnce() -> Pcr,
		errors: &mut Errors,
	) -> Option<Pcr> {
		let pid = Pid::of(pkt);
		let (broken, raw) = engine::sample(
			pkt,
			pid.as_u16(),
			continuation == Continuation::Duplicate,
			continuation == Continuation::Corrupt,
		);
		if broken && let Some(clock) = self.clocks.get_mut(&pid) {
			clock.discontinuity();
		}
		let pcr = Pcr { raw: raw?, ..at() };
		if !self.clocks.contains_key(&pid) {
			self.clocks.insert(pid, self.start(pid));
		}
		let clock = self.clocks.get_mut(&pid)?;
		let step = clock.step(pcr);
		self.intervals.pcr(pid, step, clock.rate(), errors);
		Some(pcr)
	}

	/// Read a packet on the PAT's PID through `reader`.
	#[inline(never)]
	pub fn pat(
		&mut self,
		reader: &mut PatReader,
		pkt: &TsPacket,
		continuation: Continuation,
		errors: &mut Errors,
	) -> Result<Option<PatUpdate>> {
		self.intervals.table(Pid::PAT, pkt, continuation, errors);
		let mut corrupt = 0;
		let pat = reader.read(pkt, continuation, &mut corrupt);
		let pat = self.allocated(pat)?;
		self.corrupt(Pid::PAT, corrupt);
		if let Some(PatUpdate::Changed(pat)) = &pat {
			self.pending = Some(
				pat.programs
					.iter()
					.map(|entry| [entry.program_number, entry.pmt_pid.as_u16()])
					.collect(),
			);
		}
		Ok(pat)
	}

	/// What the core returned, or the error that every later packet gets too.
	pub fn allocated<T>(&mut self, result: Result<T, OutOfMemory>) -> Result<T> {
		self.failed |= result.is_err();
		Ok(result?)
	}

	/// Follow the PAT last read, which nobody refused. Fails for good once any table could not be
	/// followed.
	#[inline]
	pub fn accept(&mut self, errors: &mut Errors) -> Result<()> {
		if self.failed {
			return Err(Error::OutOfMemory);
		}
		if let Some(entries) = self.pending.take() {
			let changes = self.routes.follow(&entries);
			self.apply(changes, errors)?;
		}
		Ok(())
	}

	/// Keep the programs in force before the PAT last read.
	pub fn refuse(&mut self) {
		self.pending = None;
	}

	/// Whether the PAT names `pid` for a PMT.
	pub fn table(&self, pid: Pid) -> bool {
		self.tables.contains_key(&pid)
	}

	/// The PMTs a packet on a [`table`](Self::table)'s PID completed.
	#[inline(never)]
	pub fn pmts(&mut self, pkt: &TsPacket, continuation: Continuation, errors: &mut Errors) -> Result<Vec<Pmt>> {
		let pid = Pid::of(pkt);
		let Some(table) = self.tables.get_mut(&pid) else {
			return Ok(Vec::new());
		};
		let mut corrupt = 0;
		let pmts = table.read(pkt, continuation, &mut corrupt);
		let pmts = self.allocated(pmts)?;
		self.intervals.table(pid, pkt, continuation, errors);
		self.corrupt(pid, corrupt);
		for pmt in &pmts {
			self.streams.clear();
			self.streams.extend(pmt.streams.iter().map(|es| es.pid.as_u16()));
			let changes = self.routes.describe(
				pid.as_u16(),
				pmt.program_number,
				pmt.pcr_pid.map(Pid::as_u16),
				&self.streams,
			);
			self.apply(changes, errors)?;
		}
		Ok(pmts)
	}

	/// The PMT reader on `pid`, with the section it has begun.
	pub fn reader(&self, pid: Pid) -> PmtReader {
		self.tables.get(&pid).cloned().unwrap_or_default()
	}

	pub fn clocks(&self) -> &FxHashMap<Pid, ProgramClock> {
		&self.clocks
	}

	pub fn crc_errors(&self) -> &BTreeMap<Pid, u64> {
		&self.crc_errors
	}

	/// The packet just read starts a PES with a PTS on `pid`.
	pub fn pts(&mut self, pid: Pid, errors: &mut Errors) {
		if self.routes.carries(pid.as_u16()) {
			self.intervals.pts(pid, errors);
		}
	}

	/// `pid` changed route.
	pub fn restart(&mut self, pid: Pid, errors: &mut Errors) {
		self.intervals.drop_pts(pid, errors);
		if let Some(table) = self.tables.get_mut(&pid) {
			*table = PmtReader::default();
		}
	}

	/// Count the intervals that have run out into `errors`, a copy.
	pub fn report(&self, errors: &mut Errors) {
		self.intervals.report(errors);
	}

	/// A clock for `pid`, which has none, counting from about where the multiplex is.
	fn start(&self, pid: Pid) -> ProgramClock {
		let reference = self.intervals.reference().and_then(|pid| self.clocks.get(&pid));
		let elapsed = reference.map_or(0, |clock| clock.at(self.count));
		let verdict = reference.map_or(self.verdict, ProgramClock::verdict);
		ProgramClock::new(pid, elapsed, verdict)
	}

	/// Count `sections` dropped on `pid` for a bad CRC.
	fn corrupt(&mut self, pid: Pid, sections: u64) {
		if sections == 0 {
			return;
		}
		let errors = self.crc_errors.entry(pid).or_default();
		*errors = errors.saturating_add(sections);
		let errors = *errors;
		let warnings = match pid {
			Pid::PAT => &mut self.pat_warnings,
			_ => &mut self.pmt_warnings,
		};
		if let Some(arrival) = self.arrival
			&& let Some(suppressed) = warnings.record(sections, arrival)
		{
			tracing::warn!(
				pid = pid.as_u16(),
				errors,
				suppressed,
				"dropped a PSI section with a bad CRC"
			);
		}
	}

	/// Apply in order, including the clock transfer before its old PID is retired.
	fn apply(&mut self, changes: Result<Vec<Change>, OutOfMemory>, errors: &mut Errors) -> Result<()> {
		for change in self.allocated(changes)? {
			match change {
				Change::NameTable(pid) => {
					self.intervals.name_table(Pid(pid));
					self.tables.entry(Pid(pid)).or_default();
				}
				Change::DropTable(pid) => {
					self.intervals.drop_table(Pid(pid), errors);
					self.tables.remove(&Pid(pid));
				}
				Change::DropPts(pid) => self.intervals.drop_pts(Pid(pid), errors),
				Change::Transfer(old, next) => self.transfer(old.map(Pid), Pid(next)),
				Change::DropClock(pid) => {
					if let Some(clock) = self.clocks.get_mut(&Pid(pid)) {
						clock.end();
					}
					self.intervals.drop_clocks(&[Pid(pid)], errors);
				}
				Change::NameClock(pid) => self.intervals.name_clock(Pid(pid), errors),
			}
		}
		Ok(())
	}

	fn transfer(&mut self, old: Option<Pid>, pid: Pid) {
		let from = old.and_then(|pid| self.clocks.get(&pid)).map(|from| from.moved(pid));
		match (self.clocks.get_mut(&pid), from) {
			(Some(clock), Some(from)) => clock.catch_up(&from, self.count),
			(Some(_), None) => {}
			(None, from) => {
				let clock = from.unwrap_or_else(|| self.start(pid));
				self.clocks.insert(pid, clock);
			}
		}
	}
}

#[cfg(test)]
mod test;
