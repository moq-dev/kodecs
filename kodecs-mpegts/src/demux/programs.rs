//! The programs a multiplex carries, with their clocks and the TR 101 290 checks timed on them.

use std::collections::{BTreeMap, HashMap};

use rustc_hash::FxHashMap;

use crate::Pid;
use crate::clock::{Pcr, ProgramClock};
use crate::health::{At, Continuation, Errors, Intervals};
use crate::packet::{self, PatReader, PmtReader, TsPacket, adaptation_valid, discontinuity_indicator};
use crate::psi::{Pat, PatUpdate, Pmt};

/// What the PAT and the PMTs say of the multiplex. Whoever reads the packets keeps the counts, so
/// that every check adds to the same ones.
#[derive(Default)]
pub(super) struct Programs {
	/// Packets read so far.
	count: u64,
	intervals: Intervals,
	/// The programs the latest PAT lists, by number.
	listed: HashMap<u16, Program>,
	/// The PMT PIDs it names, each read once however many programs share it.
	tables: FxHashMap<Pid, Table>,
	/// A PAT read but not yet followed, in case the caller refuses it.
	pending: Option<Pat>,
	/// How many of them list each elementary PID, and how many take their clock from each.
	carried: Uses,
	clocked: Uses,
	/// PSI sections dropped for a bad CRC, by PID.
	crc_errors: BTreeMap<Pid, u64>,
	/// The clock of each PID that has carried a PCR, so a program whose PMT comes later starts from
	/// what it has counted, and of each a PMT named. The 13-bit PID namespace bounds it.
	clocks: FxHashMap<Pid, ProgramClock>,
	/// The multiplex rate each clock starts from.
	pub rate: Option<u64>,
}

/// A PID that carries PMTs.
#[derive(Default)]
struct Table {
	reader: PmtReader,
	/// The program whose PMT it is, unless several share it.
	program: Option<u16>,
	/// Whether a PMT here stated that program, so one that states another is not its.
	stated: bool,
}

/// What a program's PSI says of the PIDs it reads.
struct Program {
	pmt_pid: Pid,
	pcr_pid: Option<Pid>,
	/// Its elementary PIDs, in PMT order.
	streams: Vec<Pid>,
}

/// How many programs use each PID in one way.
#[derive(Default)]
struct Uses(FxHashMap<Pid, usize>);

impl Uses {
	/// Another program uses `pid`. Returns whether it is the first.
	fn add(&mut self, pid: Pid) -> bool {
		let uses = self.0.entry(pid).or_default();
		*uses = uses.saturating_add(1);
		*uses == 1
	}

	/// A program that used `pid` stopped. Returns whether it was the last.
	fn remove(&mut self, pid: Pid) -> bool {
		let Some(uses) = self.0.get_mut(&pid) else {
			return false;
		};
		*uses = uses.saturating_sub(1);
		let last = *uses == 0;
		if last {
			self.0.remove(&pid);
		}
		last
	}

	fn contains(&self, pid: Pid) -> bool {
		self.0.contains_key(&pid)
	}
}

impl Programs {
	/// The input reached the packet at `at`.
	pub fn advance(&mut self, at: At) {
		self.count = at.count;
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
		// A retransmission repeats a clock sample rather than taking a new one, and a packet the
		// demodulator flagged corrupt has an adaptation field as untrustworthy as its payload.
		if pkt[3] & 0x20 == 0
			|| pid == Pid::NULL
			|| matches!(continuation, Continuation::Duplicate | Continuation::Corrupt)
			|| !adaptation_valid(pkt)
		{
			return None;
		}
		if discontinuity_indicator(pkt)
			&& let Some(clock) = self.clocks.get_mut(&pid)
		{
			clock.discontinuity();
		}
		let pcr = Pcr {
			raw: packet::pcr(pkt)?,
			..at()
		};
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
	) -> Option<PatUpdate> {
		self.intervals.table(Pid::PAT, pkt, continuation, errors);
		let mut corrupt = 0;
		let pat = reader.push(pkt, continuation, &mut corrupt);
		self.corrupt(Pid::PAT, corrupt);
		if let Some(PatUpdate::Changed(pat)) = &pat {
			self.pending = Some(pat.clone());
		}
		pat
	}

	/// Follow the PAT last read, which nobody refused.
	#[inline]
	pub fn accept(&mut self, errors: &mut Errors) {
		if self.pending.is_some() {
			self.follow(errors);
		}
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
	pub fn pmts(&mut self, pkt: &TsPacket, continuation: Continuation, errors: &mut Errors) -> Vec<Pmt> {
		let pid = Pid::of(pkt);
		let Some(table) = self.tables.get_mut(&pid) else {
			return Vec::new();
		};
		let mut corrupt = 0;
		let pmts = table.reader.push(pkt, continuation, &mut corrupt);
		self.intervals.table(pid, pkt, continuation, errors);
		self.corrupt(pid, corrupt);
		for pmt in &pmts {
			self.describe(pid, pmt, errors);
		}
		pmts
	}

	/// The PMT reader on `pid`, with the section it has begun.
	pub fn reader(&self, pid: Pid) -> PmtReader {
		self.tables
			.get(&pid)
			.map(|table| table.reader.clone())
			.unwrap_or_default()
	}

	pub fn clocks(&self) -> &FxHashMap<Pid, ProgramClock> {
		&self.clocks
	}

	pub fn crc_errors(&self) -> &BTreeMap<Pid, u64> {
		&self.crc_errors
	}

	/// The packet just read starts a PES with a PTS on `pid`.
	pub fn pts(&mut self, pid: Pid, errors: &mut Errors) {
		if self.carried.contains(pid) {
			self.intervals.pts(pid, errors);
		}
	}

	/// `pid` changed route.
	pub fn restart(&mut self, pid: Pid, errors: &mut Errors) {
		self.intervals.drop_pts(pid, errors);
		if let Some(table) = self.tables.get_mut(&pid) {
			table.reader = PmtReader::default();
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
		let rate = reference.map_or(self.rate, ProgramClock::rate);
		ProgramClock::new(pid, elapsed, rate)
	}

	/// Count `sections` dropped on `pid` for a bad CRC.
	fn corrupt(&mut self, pid: Pid, sections: u64) {
		if sections > 0 {
			let errors = self.crc_errors.entry(pid).or_default();
			*errors = errors.saturating_add(sections);
			tracing::warn!(pid = pid.as_u16(), "dropped a PSI section with a bad CRC");
		}
	}

	/// Follow the programs the pending PAT lists. A program keeps what its last PMT said until its
	/// next.
	#[cold]
	fn follow(&mut self, errors: &mut Errors) {
		let Some(pat) = self.pending.take() else {
			return;
		};
		let mut left = std::mem::take(&mut self.listed);
		let mut named = HashMap::new();
		for entry in &pat.programs {
			let pmt_pid = entry.pmt_pid;
			// Program number 0 is the network PID, and no PMT is on the PAT's PID or the null one. A
			// program listed again keeps its first entry.
			if entry.program_number == 0
				|| [Pid::PAT, Pid::NULL].contains(&pmt_pid)
				|| self.listed.contains_key(&entry.program_number)
			{
				continue;
			}
			let program = match left.remove(&entry.program_number) {
				Some(program) => Program { pmt_pid, ..program },
				None => Program {
					pmt_pid,
					pcr_pid: None,
					streams: Vec::new(),
				},
			};
			self.listed.insert(entry.program_number, program);
			(named.entry(pmt_pid))
				.and_modify(|program| *program = None)
				.or_insert(Some(entry.program_number));
		}
		self.tables.retain(|pid, _| {
			let kept = named.contains_key(pid);
			if !kept {
				self.intervals.drop_table(*pid, errors);
			}
			kept
		});
		for (pid, program) in named {
			self.intervals.name_table(pid);
			let table = self.tables.entry(pid).or_default();
			if table.program != program {
				(table.program, table.stated) = (program, false);
			}
		}
		let mut clocks = Vec::new();
		for program in left.into_values() {
			self.unlist(program.streams, errors);
			clocks.extend(program.pcr_pid);
		}
		self.unclock(clocks, errors);
	}

	/// Follow a PMT on `pid`: for the program it states, or for the one the PAT names `pid` for if none
	/// there ever stated that.
	#[inline(never)]
	fn describe(&mut self, pid: Pid, pmt: &Pmt, errors: &mut Errors) {
		let Some(table) = self.tables.get_mut(&pid) else {
			return;
		};
		table.stated |= table.program == Some(pmt.program_number);
		let number = table.program.filter(|_| !table.stated).unwrap_or(pmt.program_number);
		let Some(program) = self.listed.get_mut(&number).filter(|program| program.pmt_pid == pid) else {
			return;
		};
		let clock = std::mem::replace(&mut program.pcr_pid, pmt.pcr_pid);
		let old = match pmt.streams.iter().map(|es| es.pid).eq(program.streams.iter().copied()) {
			true => None,
			false => Some(std::mem::replace(
				&mut program.streams,
				pmt.streams.iter().map(|es| es.pid).collect(),
			)),
		};
		if let Some(old) = old {
			for es in &pmt.streams {
				self.carried.add(es.pid);
			}
			self.unlist(old, errors);
		}
		if clock == pmt.pcr_pid {
			return;
		}
		if let Some(pid) = pmt.pcr_pid {
			// The program's clock carries on from another PID.
			let from = clock.and_then(|pid| self.clocks.get(&pid)).map(|from| from.moved(pid));
			match (self.clocks.get_mut(&pid), from) {
				(Some(clock), Some(from)) => clock.catch_up(&from, self.count),
				(Some(_), None) => {}
				(None, from) => {
					let clock = from.unwrap_or_else(|| self.start(pid));
					self.clocks.insert(pid, clock);
				}
			}
		}
		// Transfer timing first, then retire the old PID before naming its replacement.
		// A lone program changing PIDs never shares its interval with another clock.
		self.unclock(clock, errors);
		if let Some(pid) = pmt.pcr_pid
			&& self.clocked.add(pid)
		{
			self.intervals.name_clock(pid, errors);
		}
	}

	/// A program stopped listing `streams`.
	fn unlist(&mut self, streams: Vec<Pid>, errors: &mut Errors) {
		for pid in streams {
			if self.carried.remove(pid) {
				self.intervals.drop_pts(pid, errors);
			}
		}
	}

	/// Programs stopped taking their clocks from `pids`, one for each, all at once.
	fn unclock(&mut self, pids: impl IntoIterator<Item = Pid>, errors: &mut Errors) {
		let mut unused = Vec::new();
		for pid in pids {
			if self.clocked.remove(pid) {
				if let Some(clock) = self.clocks.get_mut(&pid) {
					clock.end();
				}
				unused.push(pid);
			}
		}
		self.intervals.drop_clocks(&unused, errors);
	}
}

#[cfg(test)]
mod test;
