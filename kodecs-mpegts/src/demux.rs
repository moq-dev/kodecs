//! The packet layer of a TS import, run once however many programs read the input.

mod programs;
mod unclaimed;

pub use unclaimed::Unclaimed;

use std::collections::{BTreeMap, VecDeque};
use std::time::Instant;

use bytes::Bytes;
use rustc_hash::FxHashMap;

use crate::Pid;
use crate::clock::{Pcr, ProgramClock};
#[cfg(test)]
use crate::engine::LookaheadCore;
use crate::engine::{DemuxCore, Reader, StepOutcome};
use crate::error::Error;
use crate::health::{Continuation, Errors, PidErrors};
use crate::mux_rate::{Meter, Verdict};
#[cfg(test)]
use crate::packet::PmtReader;
use crate::packet::{PACKET_SIZE, PatReader};
use crate::psi::{PatUpdate, Pmt};
use crate::work::work;
use programs::Programs;

/// Receive and optional sender wall time of a chunk of transport bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Arrival {
	/// Monotonic receive time.
	pub arrival: Instant,
	/// Wall time from the sender, when known.
	pub sent: Option<std::time::SystemTime>,
}

impl Arrival {
	/// Received at `arrival`, and `sent` when the transport says.
	pub fn new(arrival: Instant, sent: Option<std::time::SystemTime>) -> Self {
		Self { arrival, sent }
	}
}

impl From<Instant> for Arrival {
	fn from(arrival: Instant) -> Self {
		Self::new(arrival, None)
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

/// Frames the input into packets and reads what every program shares: sync, each PID's
/// continuity and clock, the PAT and every PMT, the standalone SI sections, and the TR 101 290
/// checks on them.
pub struct Demux {
	/// Whole-packet accumulator; a trailing partial packet waits for the next call.
	scratch: Vec<u8>,
	core: DemuxCore,
	/// First chunk arrival instant, used to convert `Instant` to monotonic `i64` nanoseconds.
	arrival_origin: Option<Instant>,
	/// When each pushed input chunk not yet wholly framed arrived, oldest first, with its end
	/// offset and precomputed nanoseconds since `arrival_origin`.
	arrivals: VecDeque<(u64, Arrival, i64)>,
	/// PAT assembler kept as `PatReader` so lookahead cloning shares its `Arc` sections in O(1).
	pat: PatReader,
	programs: Programs,
	/// The PMTs the current packet completed.
	pmts: Vec<Pmt>,
	/// The SI sections the current packet completed.
	sections: Vec<Bytes>,
}

impl Default for Demux {
	fn default() -> Self {
		Self::new(false)
	}
}

/// One packet, and what the shared layer read out of it.
#[non_exhaustive]
pub struct Packet<'a> {
	/// The complete transport packet, including its sync byte.
	pub pkt: &'a [u8; PACKET_SIZE],
	/// Arrival time of the chunk that completed this packet.
	pub arrival: Instant,
	/// When the transport says the chunk that completed it was sent, as `arrival` is when that
	/// chunk arrived.
	pub sent: Option<std::time::SystemTime>,
	/// The 13-bit transport PID.
	pub pid: Pid,
	/// The packet's offset in the input.
	pub offset: u64,
	/// Packets framed through this one, every PID and null stuffing included.
	pub count: u64,
	/// What it means for the bytes already accumulated on its PID.
	pub continuation: Continuation,
	/// The PCR it carries, already on its PID's [`clock`](Self::clock). `None` on a retransmission,
	/// and on a packet whose adaptation field cannot be trusted.
	pub pcr: Option<Pcr>,
	/// The whole PAT this packet completed, or that it repeated one.
	pub pat: Option<PatUpdate>,
	/// The PMTs this packet completed on a PID the PAT names, of every program on it.
	pub pmts: &'a [Pmt],
	/// The SI sections this packet completed.
	pub sections: &'a [Bytes],
	clocks: &'a FxHashMap<Pid, ProgramClock>,
}

impl<'a> Packet<'a> {
	/// [`Demux::clock`], through this packet.
	pub fn clock(&self, pid: Pid) -> Option<&'a ProgramClock> {
		self.clocks.get(&pid)
	}
}

/// Where a caller reads packets ahead of routing, with their continuity from there.
#[cfg(test)]
pub(crate) struct Cursor {
	/// The input offset of the next byte to read.
	pub at: u64,
	synced: bool,
	continuity: LookaheadCore,
}

#[cfg(test)]
impl Cursor {
	/// `pid` changed route in what was read ahead, as [`Demux::restart`] says of one routed.
	pub fn restart(&mut self, pid: Pid) -> crate::Result<()> {
		self.continuity.restart(pid.as_u16()).map_err(|_| Error::OutOfMemory)
	}
}

/// One packet read ahead of routing.
#[cfg(test)]
pub(crate) struct Ahead<'a> {
	pub pkt: &'a [u8; PACKET_SIZE],
	/// The packet's offset in the input.
	pub offset: u64,
	/// What [`Packet::continuation`] will say of it.
	pub continuation: Continuation,
}

impl Demux {
	/// A parser that reassembles the standalone SI PIDs when `si` is set.
	pub fn new(si: bool) -> Self {
		Self {
			scratch: Vec::new(),
			core: DemuxCore::new(si),
			arrival_origin: None,
			arrivals: VecDeque::new(),
			pat: PatReader::default(),
			programs: Programs::default(),
			pmts: Vec::new(),
			sections: Vec::new(),
		}
	}

	/// Start every clock from `rate`, measured on this multiplex before, which stands until a window
	/// of its PCRs confirms or replaces it. `None` or zero is not measured yet.
	pub fn with_rate(self, rate: Option<u64>) -> Self {
		self.with_verdict(Meter::measured(rate).verdict())
	}

	/// Start every clock from `verdict`, reached on this multiplex before
	/// ([`ProgramClock::verdict`]), which stands until a window of its PCRs confirms or replaces it.
	pub fn with_verdict(mut self, verdict: Verdict) -> Self {
		self.programs.verdict = verdict;
		self
	}

	/// Append input, with its original receive and send times; [`next`](Self::next) frames it.
	pub fn push(&mut self, data: &[u8], time: Arrival) {
		self.scratch.extend_from_slice(data);
		if !data.is_empty() {
			let origin = *self.arrival_origin.get_or_insert(time.arrival);
			let nanos = since(origin, time.arrival);
			let end = self.core.end(self.scratch.len());
			self.arrivals.push_back((end, time, nanos));
		}
	}

	#[inline(never)]
	fn accept_pat(&mut self) -> crate::Result<()> {
		let actions = self.core.accept_pat().map_err(|_| Error::OutOfMemory)?;
		let count = self.core.count();
		let reference = self.core.reference_clock().map(Pid);
		for index in 0..actions.len() {
			if let Some(action) = actions.get(index) {
				self.programs.apply_clock(action, count, reference);
			}
		}
		Ok(())
	}

	/// The next whole packet pushed, or `None` once only a partial packet remains, at which
	/// point the caller [`drain`](Self::drain)s.
	///
	/// [`Error::OutOfMemory`] if a section could not be read or the programs
	/// a table lists followed. That loses the packet and part of the table, so every later call fails
	/// too.
	#[expect(
		clippy::should_implement_trait,
		reason = "the packet borrows the demux scratch buffer"
	)]
	pub fn next(&mut self) -> crate::Result<Option<Packet<'_>>> {
		let single_arrival = if self.arrivals.len() == 1 {
			self.arrivals.front().map(|&(_, _, nanos)| nanos)
		} else {
			None
		};
		let routed = match self.core.step(&self.scratch, single_arrival) {
			Ok(StepOutcome::Packet(routed)) => routed,
			Ok(StepOutcome::None(scanned)) => {
				work(scanned);
				return Ok(None);
			}
			Ok(StepOutcome::AcceptPat) => {
				self.accept_pat()?;
				match self.core.step(&self.scratch, single_arrival) {
					Ok(StepOutcome::Packet(routed)) => routed,
					Ok(StepOutcome::None(scanned)) => {
						work(scanned);
						return Ok(None);
					}
					Ok(StepOutcome::AcceptPat) => return Ok(None),
					Err(_) => return Err(Error::OutOfMemory),
				}
			}
			Err(_) => return Err(Error::OutOfMemory),
		};
		work(routed.work);
		let pkt: &[u8; PACKET_SIZE] = match self.scratch.get(routed.index..).and_then(|rest| rest.first_chunk()) {
			Some(pkt) => pkt,
			None => return Ok(None),
		};

		let (arrival, sent, arrival_nanos) = if single_arrival.is_some() {
			let Some(&(_, Arrival { arrival, sent }, nanos)) = self.arrivals.front() else {
				return Ok(None);
			};
			(arrival, sent, nanos)
		} else {
			while self
				.arrivals
				.front()
				.is_some_and(|&(end, ..)| self.core.spent(end, false))
			{
				self.arrivals.pop_front();
			}
			let Some(&(_, Arrival { arrival, sent }, nanos)) = self.arrivals.front() else {
				return Ok(None);
			};
			self.core.advance_clock(routed.count, nanos);
			(arrival, sent, nanos)
		};

		let pid = Pid(routed.pid);
		let continuation = Continuation::of(routed.chain);
		let pcr = if routed.pcr_break || routed.raw_pcr.is_some() {
			let reference = self.core.reference_clock().map(Pid);
			if let Some((pcr, step, rate)) =
				self.programs
					.pcr(pid, routed.raw_pcr, routed.pcr_break, routed.count, reference, || Pcr {
						sent,
						..Pcr::new(0, routed.offset, routed.count, arrival)
					}) {
				self.core
					.record_pcr(routed.pid, step, rate)
					.map_err(|_| Error::OutOfMemory)?;
				Some(pcr)
			} else {
				None
			}
		} else {
			None
		};

		let mut pat = None;
		if !self.sections.is_empty() {
			self.sections.clear();
		}
		if !self.pmts.is_empty() {
			self.pmts.clear();
		}
		match routed.reader {
			Reader::None => {}
			Reader::Pat => {
				self.core.pat_table_tick(pkt, routed.chain);
				let mut corrupt = 0;
				let update = match self.pat.read(pkt, continuation, &mut corrupt) {
					Ok(update) => update,
					Err(_) => {
						self.core.fail();
						return Err(Error::OutOfMemory);
					}
				};
				if corrupt > 0 {
					let suppressed = self.core.pat_corrupt(corrupt, arrival_nanos);
					self.programs.record_corrupt(Pid::PAT, corrupt, suppressed);
				}
				if let Some(PatUpdate::Changed(changed)) = &update {
					let mut entries = Vec::new();
					if entries.try_reserve_exact(changed.programs.len()).is_err() {
						self.core.fail();
						return Err(Error::OutOfMemory);
					}
					for entry in &changed.programs {
						entries.push([entry.program_number, entry.pmt_pid.as_u16()]);
					}
					self.core.set_pending_pat(&entries).map_err(|_| Error::OutOfMemory)?;
				}
				pat = update;
			}
			Reader::Pmt => {
				let outcome = self
					.core
					.step_pmt(routed.pid, pkt, routed.chain, arrival_nanos)
					.map_err(|_| Error::OutOfMemory)?;
				work(outcome.work());
				if outcome.corrupt() > 0 {
					self.programs
						.record_corrupt(pid, outcome.corrupt(), outcome.warn_suppressed());
				}
				let clock_count = outcome.clock_count();
				if clock_count > 0 {
					let reference = self.core.reference_clock().map(Pid);
					for index in 0..clock_count {
						if let Some(action) = outcome.clock_action(index) {
							self.programs.apply_clock(action, routed.count, reference);
						}
					}
				}
				let pmt_count = outcome.pmt_count();
				if pmt_count > 0 {
					if self.pmts.try_reserve(pmt_count).is_err() {
						self.core.fail();
						return Err(Error::OutOfMemory);
					}
					for index in 0..pmt_count {
						if let Some(map) = outcome.pmt_map(index) {
							match Pmt::from_map(outcome.pmt_section(index), map) {
								Ok(Some(pmt)) => self.pmts.push(pmt),
								Ok(None) => {}
								Err(_) => {
									self.core.fail();
									return Err(Error::OutOfMemory);
								}
							}
						}
					}
				}
			}
			Reader::Si => {
				let mut completed = self
					.core
					.step_si(routed.pid, pkt, routed.chain)
					.map_err(|_| Error::OutOfMemory)?;
				work(completed.total_bytes());
				let count = completed.len();
				if count > 0 {
					if self.sections.try_reserve(count).is_err() {
						self.core.fail();
						return Err(Error::OutOfMemory);
					}
					for index in 0..count {
						self.sections.push(Bytes::from(completed.take_data(index)));
					}
				}
			}
		}

		Ok(Some(Packet {
			pkt,
			arrival,
			sent,
			pid,
			offset: routed.offset,
			count: routed.count,
			continuation,
			pcr,
			pat,
			pmts: &self.pmts,
			sections: &self.sections,
			clocks: self.programs.clocks(),
		}))
	}

	/// The clock of `pid`, once it has carried a PCR or a PMT has named it, as of the last packet
	/// framed. A clock a PMT moves to a PID that had none carries on from the one before.
	pub fn clock(&self, pid: Pid) -> Option<&ProgramClock> {
		self.programs.clocks().get(&pid)
	}

	/// The last packet framed starts a PES with a PTS on `pid`, a stream with a cadence to hold,
	/// which `PTS_error` grades from here until the stream [restarts](Self::restart) or no PMT lists
	/// it. Leave out streams that only speak now and then, such as subtitles.
	pub fn pts(&mut self, pid: Pid) {
		self.core.pts(pid.as_u16());
	}

	/// Raw accessors for cohesive Rattle lookahead in [`crate::step::Steps`].
	pub(crate) fn core_ref(&self) -> &DemuxCore {
		&self.core
	}

	pub(crate) fn scratch_ref(&self) -> &[u8] {
		&self.scratch
	}

	pub(crate) fn pat_state(&self) -> (&[u8], bool, Option<&crate::engine::PatTable>) {
		self.pat.state()
	}

	/// Peek the next unrouted packet directly for the step detector hot path.
	#[inline(always)]
	pub(crate) fn front_raw(&self) -> Option<(&[u8; PACKET_SIZE], u64, bool, crate::engine::Chain)> {
		let (scanned, found) = self.core.front(&self.scratch);
		work(scanned);
		let found = found?;
		let pkt = self.scratch.get(found.index..)?.first_chunk()?;
		Some((pkt, found.offset, found.synced, found.chain))
	}

	/// The packet [`next`](Self::next) returns next, not yet routed, and a cursor to read ahead
	/// from it, itself first.
	#[cfg(test)]
	pub(crate) fn front(&self) -> Option<(Ahead<'_>, Cursor)> {
		let (scanned, found) = self.core.front(&self.scratch);
		work(scanned);
		let found = found?;
		let pkt = self.scratch.get(found.index..)?.first_chunk()?;
		let cursor = Cursor {
			at: found.offset,
			synced: found.synced,
			continuity: LookaheadCore::new(),
		};
		Some((
			Ahead {
				pkt,
				offset: found.offset,
				continuation: Continuation::of(found.chain),
			},
			cursor,
		))
	}

	/// The next packet at `cursor`, advancing it. `None` once only a partial packet remains,
	/// with the cursor left where more input resumes. Nothing may route meanwhile: the chains the
	/// cursor has yet to read are the ones as routed.
	#[cfg(test)]
	pub(crate) fn peek(&self, cursor: &mut Cursor) -> crate::Result<Option<Ahead<'_>>> {
		let (next, synced, scanned, found) = self
			.core
			.peek(&self.scratch, &mut cursor.continuity, cursor.at, cursor.synced)
			.map_err(|_| Error::OutOfMemory)?;
		work(scanned);
		cursor.at = next;
		cursor.synced = synced;
		let Some(found) = found else {
			return Ok(None);
		};
		let Some(pkt) = self.scratch.get(found.index..).and_then(|rest| rest.first_chunk()) else {
			return Ok(None);
		};
		Ok(Some(Ahead {
			pkt,
			offset: found.offset,
			continuation: Continuation::of(found.chain),
		}))
	}

	/// Continue reading the PAT from the routing cursor without consuming input or copying the
	/// table collected.
	#[cfg(test)]
	pub(crate) fn pat_reader(&self) -> crate::Result<PatReader> {
		self.pat.try_clone()
	}

	/// [`pat_reader`](Self::pat_reader) for the PMT PID `pid`, with the section it has begun.
	#[cfg(test)]
	pub(crate) fn pmt_reader(&self, pid: Pid) -> crate::Result<PmtReader> {
		match self.core.pmt_reader_state(pid.as_u16()) {
			Some((bytes, started)) => PmtReader::from_state(bytes, started),
			None => Ok(PmtReader::default()),
		}
	}

	/// Return the last PAT as a change again when it next comes round whole, for a caller that
	/// refused it and so does not follow it. Called before the next packet is read, it keeps the
	/// programs in force, their PMTs and their checks.
	pub fn refuse_pat(&mut self) {
		self.core.refuse_pat();
		self.pat.forget();
	}

	/// The input pushed but not yet framed, what [`next`](Self::next) would read on, split where
	/// the chunks it was pushed in meet, each with both timestamps.
	pub fn remainder(&self) -> Vec<(Bytes, Arrival)> {
		let mut previous = 0;
		let mut chunks = Vec::new();
		for &(end, time, _) in &self.arrivals {
			// Each chunk's end was recorded at the end of `scratch`.
			if let Some((start, stop)) = self.core.remainder(previous, end)
				&& let Some(chunk) = self.scratch.get(start..stop)
			{
				chunks.push((Bytes::copy_from_slice(chunk), time));
			}
			previous = end;
		}
		chunks
	}

	/// Drop the framed input, keeping what is left for the next push. Once every whole packet is
	/// read, the checks are graded through the last chunk's arrival.
	pub fn drain(&mut self) {
		let (off, scanned) = self.core.drain(&self.scratch);
		work(scanned);
		self.scratch.drain(..off);
		// Input a resync skipped frames no packet, so its chunks would otherwise linger.
		while self
			.arrivals
			.front()
			.is_some_and(|&(end, ..)| self.core.spent(end, true))
		{
			self.arrivals.pop_front();
		}
	}

	/// No input follows: release the storage that held a partial packet for the next push.
	pub fn finish(&mut self) {
		let scanned = self.core.finish(&self.scratch);
		work(scanned);
		self.scratch = Vec::new();
		self.arrivals = VecDeque::new();
	}

	/// `pid` changed route: its next packet starts a fresh chain. Drop whatever was accumulating
	/// on it too, as the tables and SI read here do.
	pub fn restart(&mut self, pid: Pid) {
		self.core.restart(pid.as_u16());
		if pid == Pid::PAT {
			self.pat.restart();
		}
	}

	/// The TR 101 290 counts, each PID's once however many programs read it.
	pub fn errors(&self) -> Errors {
		let (ts_sync_loss, sync_byte_error) = self.core.sync_errors();
		let mut errors = Errors {
			ts_sync_loss,
			sync_byte_error,
			pat_error: self.core.pat_error(),
			pids: BTreeMap::new(),
		};
		for index in 0..self.core.error_pid_count() {
			if let Some(counts) = self.core.error_pid(index) {
				let entry = PidErrors {
					continuity_count_error: counts.continuity_count_error,
					transport_error: counts.transport_error,
					pmt_error: counts.pmt_error,
					pcr_repetition_error: counts.pcr_repetition_error,
					pcr_discontinuity_indicator_error: counts.pcr_discontinuity_indicator_error,
					pts_error: counts.pts_error,
				};
				if entry != PidErrors::default() {
					errors.pids.insert(Pid(counts.pid), entry);
				}
			}
		}
		for index in 0..self.core.pmt_timer_count() {
			if let Some((pid, late)) = self.core.pmt_late(index) {
				errors.count(Pid(pid), late, |pid| &mut pid.pmt_error);
			}
		}
		for index in 0..self.core.pcr_timer_count() {
			if let Some((pid, late)) = self.core.pcr_late(index) {
				errors.count(Pid(pid), late, |pid| &mut pid.pcr_repetition_error);
			}
		}
		for index in 0..self.core.pts_timer_count() {
			if let Some((pid, late)) = self.core.pts_late(index) {
				errors.count(Pid(pid), late, |pid| &mut pid.pts_error);
			}
		}
		errors
	}

	/// PAT and PMT sections dropped for a bad CRC, on each PID that had one.
	pub fn crc_errors(&self) -> &BTreeMap<Pid, u64> {
		self.programs.crc_errors()
	}

	/// Input held for the next push: at most a partial packet once drained.
	pub fn held(&self) -> usize {
		self.scratch.len()
	}
}

#[cfg(test)]
mod test;
