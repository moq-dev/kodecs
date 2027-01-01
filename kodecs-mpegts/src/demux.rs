//! The packet layer of a TS import, run once however many programs read the input.

mod programs;
mod unclaimed;

pub use unclaimed::Unclaimed;

use std::collections::{BTreeMap, HashMap, VecDeque};

use crate::Pid;
use bytes::Bytes;
use rustc_hash::FxHashMap;

use super::health::{At, Continuation, Errors, Lookahead, Multiplex};
use super::psi::{PatUpdate, Pmt};
use crate::clock::{Pcr, ProgramClock};
use crate::engine::{self, Input, Reader};
use crate::mux_rate::{Meter, Verdict};
use crate::packet::{PatReader, PmtReader, SectionReassembler};
use crate::si::SI_PIDS;
use crate::work::work;
use programs::Programs;

/// Receive and optional sender wall time of a chunk of transport bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Arrival {
	/// Monotonic receive time.
	pub arrival: std::time::Instant,
	/// Wall time from the sender, when known.
	pub sent: Option<std::time::SystemTime>,
}

impl Arrival {
	/// Received at `arrival`, and `sent` when the transport says.
	pub fn new(arrival: std::time::Instant, sent: Option<std::time::SystemTime>) -> Self {
		Self { arrival, sent }
	}
}

impl From<std::time::Instant> for Arrival {
	fn from(arrival: std::time::Instant) -> Self {
		Self::new(arrival, None)
	}
}

/// Frames the input into packets and reads what every program shares: sync, each PID's
/// continuity and clock, the PAT and every PMT, the standalone SI sections, and the TR 101 290
/// checks on them.
#[derive(Default)]
pub struct Demux {
	/// Whole-packet accumulator; a trailing partial packet waits for the next call.
	scratch: Vec<u8>,
	input: Input,
	/// When each pushed input chunk not yet wholly framed arrived, and when the transport says it
	/// was sent, oldest first, with the input offset it ends at. A packet is stamped with the chunk
	/// that completed it, so input held back for a later call keeps its own arrival.
	arrivals: VecDeque<(u64, Arrival)>,
	health: Multiplex,
	pat: PatReader,
	programs: Programs,
	/// The PMTs the current packet completed.
	pmts: Vec<Pmt>,
	/// Reassemblers for the standalone SI PIDs, when anything reads them.
	si: Option<HashMap<Pid, SectionReassembler>>,
	/// The SI sections the current packet completed.
	sections: Vec<Bytes>,
}

/// One packet, and what the shared layer read out of it.
#[non_exhaustive]
pub struct Packet<'a> {
	/// The complete transport packet, including its sync byte.
	pub pkt: &'a [u8; crate::packet::PACKET_SIZE],
	/// Arrival time of the chunk that completed this packet.
	pub arrival: std::time::Instant,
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
pub(crate) struct Cursor {
	/// The input offset of the next byte to read.
	pub at: u64,
	synced: bool,
	continuity: Lookahead,
}

impl Cursor {
	/// `pid` changed route in what was read ahead, as [`Demux::restart`] says of one routed.
	pub fn restart(&mut self, pid: Pid) {
		self.continuity.restart(pid);
	}
}

/// One packet read ahead of routing.
pub(crate) struct Ahead<'a> {
	pub pkt: &'a [u8; crate::packet::PACKET_SIZE],
	/// The packet's offset in the input.
	pub offset: u64,
	/// What [`Packet::continuation`] will say of it.
	pub continuation: Continuation,
}

impl Default for Input {
	fn default() -> Self {
		Self::new()
	}
}

impl Demux {
	/// A parser that reassembles the standalone SI PIDs when `si` is set.
	pub fn new(si: bool) -> Self {
		Self {
			si: si.then(HashMap::new),
			..Default::default()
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
			let end = self.input.end(self.scratch.len());
			self.arrivals.push_back((end, time));
		}
	}

	/// The next whole packet pushed, or `None` once only a partial packet remains, at which
	/// point the caller [`drain`](Self::drain)s.
	///
	/// [`Error::OutOfMemory`](crate::Error::OutOfMemory) if a section could not be read or the programs
	/// a table lists followed. That loses the packet and part of the table, so every later call fails
	/// too.
	#[expect(
		clippy::should_implement_trait,
		reason = "the packet borrows the demux scratch buffer"
	)]
	pub fn next(&mut self) -> crate::Result<Option<Packet<'_>>> {
		self.programs.accept(self.health.errors_mut())?;
		let (scan, count) = self.input.route(&self.scratch);
		work(scan.work);
		let Some(engine::Position { index: at, offset }) = scan.packet else {
			return Ok(None);
		};
		self.health.routed(&self.scratch, at);
		let pkt: &[u8; crate::packet::PACKET_SIZE] = match self.scratch.get(at..).and_then(|rest| rest.first_chunk()) {
			Some(pkt) => pkt,
			None => return Ok(None),
		};
		let pid = Pid::of(pkt);
		let continuation = self.health.packet(pkt);

		// Chunks that ended before this packet did are framed already: forget them.
		while self
			.arrivals
			.front()
			.is_some_and(|(end, _)| self.input.spent(*end, false))
		{
			self.arrivals.pop_front();
		}
		let Some(&(_, Arrival { arrival, sent })) = self.arrivals.front() else {
			return Ok(None);
		};

		let errors = self.health.errors_mut();
		self.programs.advance(At { count, arrival });
		let pcr = self.programs.pcr(
			pkt,
			continuation,
			|| Pcr {
				sent,
				..Pcr::new(0, offset, count, arrival)
			},
			errors,
		);

		let mut pat = None;
		self.sections.clear();
		self.pmts.clear();
		match engine::reader(
			pid.as_u16(),
			self.programs.table(pid),
			self.si.is_some() && SI_PIDS.contains(&pid),
		) {
			Reader::Pat => pat = self.programs.pat(&mut self.pat, pkt, continuation, errors)?,
			Reader::Pmt => self.pmts = self.programs.pmts(pkt, continuation, errors)?,
			Reader::Si => {
				if let Some(si) = &mut self.si {
					let sections = si.entry(pid).or_default().read(pkt, continuation, 0, None);
					let sections = self.programs.allocated(sections)?;
					self.sections
						.extend(sections.into_iter().map(|section| Bytes::from(section.data)));
				}
			}
			Reader::None => {}
		}

		Ok(Some(Packet {
			pkt,
			arrival,
			sent,
			pid,
			offset,
			count,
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
		self.programs.pts(pid, self.health.errors_mut());
	}

	/// The packet [`next`](Self::next) returns next, not yet routed, and a cursor to read ahead
	/// from it, itself first.
	pub(crate) fn front(&self) -> Option<(Ahead<'_>, Cursor)> {
		let (mut at, mut synced) = self.input.cursor();
		let (offset, pkt) = self.frame(&mut at, &mut synced)?;
		let cursor = Cursor {
			at: offset,
			synced,
			continuity: Lookahead::default(),
		};
		let continuation = self.health.peek(pkt);
		Some((
			Ahead {
				pkt,
				offset,
				continuation,
			},
			cursor,
		))
	}

	/// The next packet at `cursor`, advancing it. `None` once only a partial packet remains,
	/// with the cursor left where more input resumes. Nothing may route meanwhile: the chains the
	/// cursor has yet to read are the ones as routed.
	pub(crate) fn peek(&self, cursor: &mut Cursor) -> Option<Ahead<'_>> {
		let (offset, pkt) = self.frame(&mut cursor.at, &mut cursor.synced)?;
		Some(Ahead {
			pkt,
			offset,
			continuation: cursor.continuity.packet(&self.health, pkt),
		})
	}

	/// Advance the lookahead cursor on the same grid as routing.
	fn frame(&self, at: &mut u64, synced: &mut bool) -> Option<(u64, &[u8; crate::packet::PACKET_SIZE])> {
		let scan = self.input.peek(&self.scratch, *at, *synced);
		work(scan.work);
		*at = scan.next;
		*synced = scan.synced;
		let packet = scan.packet?;
		Some((packet.offset, self.scratch.get(packet.index..)?.first_chunk()?))
	}

	/// Continue reading the PAT from the routing cursor without consuming input or copying the
	/// table collected.
	pub(crate) fn pat_reader(&self) -> PatReader {
		self.pat.clone()
	}

	/// [`pat_reader`](Self::pat_reader) for the PMT PID `pid`, with the section it has begun.
	pub(crate) fn pmt_reader(&self, pid: Pid) -> PmtReader {
		self.programs.reader(pid)
	}

	/// Return the last PAT as a change again when it next comes round whole, for a caller that
	/// refused it and so does not follow it. Called before the next packet is read, it keeps the
	/// programs in force, their PMTs and their checks.
	pub fn refuse_pat(&mut self) {
		self.programs.refuse();
		self.pat.forget();
	}

	/// The input pushed but not yet framed, what [`next`](Self::next) would read on, split where
	/// the chunks it was pushed in meet, each with both timestamps.
	pub fn remainder(&self) -> Vec<(Bytes, Arrival)> {
		let mut previous = 0;
		let mut chunks = Vec::new();
		for &(end, time) in &self.arrivals {
			// Each chunk's end was recorded at the end of `scratch`.
			if let Some((start, stop)) = self.input.remainder(previous, end)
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
		if self.front().is_none() {
			self.programs.settle();
		}
		let off = self.input.drain();
		self.health.drained(&self.scratch, off);
		self.scratch.drain(..off);
		// Input a resync skipped frames no packet, so its chunks would otherwise linger.
		while self
			.arrivals
			.front()
			.is_some_and(|&(end, ..)| self.input.spent(end, true))
		{
			self.arrivals.pop_front();
		}
	}

	/// No input follows: release the storage that held a partial packet for the next push.
	pub fn finish(&mut self) {
		// At EOF a partial packet is discarded. A whole packet still waiting to route
		// belongs to the replacement identity, which grades its own input.
		if self.front().is_none() {
			self.programs.settle();
			self.health.drained(&self.scratch, self.scratch.len());
		}
		self.input.finish();
		self.scratch = Vec::new();
		self.arrivals = VecDeque::new();
	}

	/// `pid` changed route: its next packet starts a fresh chain. Drop whatever was accumulating
	/// on it too, as the tables and SI read here do.
	pub fn restart(&mut self, pid: Pid) {
		self.health.restart(pid);
		self.programs.restart(pid, self.health.errors_mut());
		if pid == Pid::PAT {
			self.pat.restart();
		}
		if let Some(si) = &mut self.si {
			si.remove(&pid);
		}
	}

	/// The TR 101 290 counts, each PID's once however many programs read it.
	pub fn errors(&self) -> Errors {
		let mut errors = self.health.errors().clone();
		self.programs.report(&mut errors);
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
