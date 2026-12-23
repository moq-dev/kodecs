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
use crate::packet::{Framer, PatReader, PmtReader, SectionReassembler};
use crate::si::SI_PIDS;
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
	/// The first byte of `scratch` not yet framed.
	off: usize,
	framer: Framer,
	/// The input offset of the first byte in `scratch`.
	position: u64,
	/// Packets framed so far, every PID and null stuffing included.
	packets: u64,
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
	framer: Framer,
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

#[expect(
	clippy::arithmetic_side_effects,
	clippy::indexing_slicing,
	reason = "chunk ends partition the scratch buffer and all positions are offsets within one u64 byte stream"
)]
impl Demux {
	/// A parser that reassembles the standalone SI PIDs when `si` is set.
	pub fn new(si: bool) -> Self {
		Self {
			si: si.then(HashMap::new),
			..Default::default()
		}
	}

	/// Start every clock from `rate`, measured on this multiplex before, which stands until a window
	/// of its PCRs confirms, replaces or clears it.
	pub fn with_rate(mut self, rate: Option<u64>) -> Self {
		self.programs.rate = rate;
		self
	}

	/// Append input, with its original receive and send times; [`next`](Self::next) frames it.
	pub fn push(&mut self, data: &[u8], time: Arrival) {
		self.scratch.extend_from_slice(data);
		if !data.is_empty() {
			let end = self.position + self.scratch.len() as u64;
			self.arrivals.push_back((end, time));
		}
	}

	/// The next whole packet pushed, or `None` once only a partial packet remains, at which
	/// point the caller [`drain`](Self::drain)s.
	#[expect(
		clippy::should_implement_trait,
		reason = "the packet borrows the demux scratch buffer"
	)]
	pub fn next(&mut self) -> Option<Packet<'_>> {
		self.programs.accept(self.health.errors_mut());
		let at = self.framer.next(&self.scratch, &mut self.off)?;
		self.health.routed(&self.scratch, at);
		self.packets += 1;
		let offset = self.position + at as u64;
		let pkt: &[u8; crate::packet::PACKET_SIZE] = self.scratch.get(at..)?.first_chunk()?;
		let pid = Pid::of(pkt);
		let continuation = self.health.packet(pkt);

		// Chunks that ended before this packet did are framed already: forget them.
		let end = offset + crate::packet::PACKET_SIZE as u64;
		while self.arrivals.len() > 1 && self.arrivals.front().is_some_and(|(pos, _)| *pos < end) {
			self.arrivals.pop_front();
		}
		let &(_, Arrival { arrival, sent }) = self.arrivals.front()?;

		let errors = self.health.errors_mut();
		self.programs.advance(At {
			count: self.packets,
			arrival,
		});
		let pcr = self.programs.pcr(
			pkt,
			continuation,
			|| Pcr {
				sent,
				..Pcr::new(0, offset, self.packets, arrival)
			},
			errors,
		);

		let mut pat = None;
		self.sections.clear();
		self.pmts.clear();
		if pid == Pid::PAT {
			pat = self.programs.pat(&mut self.pat, pkt, continuation, errors);
		} else if self.programs.table(pid) {
			self.pmts = self.programs.pmts(pkt, continuation, errors);
		} else if let Some(si) = &mut self.si
			&& SI_PIDS.contains(&pid)
		{
			let mut sections = Vec::new();
			si.entry(pid).or_default().push(pkt, continuation, &mut sections);
			self.sections.extend(sections.into_iter().map(Bytes::from));
		}

		Some(Packet {
			pkt,
			arrival,
			sent,
			pid,
			offset,
			count: self.packets,
			continuation,
			pcr,
			pat,
			pmts: &self.pmts,
			sections: &self.sections,
			clocks: self.programs.clocks(),
		})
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
		let (mut at, mut framer) = (self.position + self.off as u64, self.framer);
		let (offset, pkt) = self.frame(&mut at, &mut framer)?;
		let cursor = Cursor {
			at: offset,
			framer,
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
		let (offset, pkt) = self.frame(&mut cursor.at, &mut cursor.framer)?;
		Some(Ahead {
			pkt,
			offset,
			continuation: cursor.continuity.packet(&self.health, pkt),
		})
	}

	/// Frame the next whole packet at or after input offset `*at`, advancing `*at` and `framer`
	/// as [`next`](Self::next) would.
	fn frame(&self, at: &mut u64, framer: &mut Framer) -> Option<(u64, &[u8; crate::packet::PACKET_SIZE])> {
		let mut off = usize::try_from(at.checked_sub(self.position)?).ok()?;
		if off > self.scratch.len() {
			return None;
		}
		let found = framer.next(&self.scratch, &mut off);
		*at = self.position + off as u64;
		let found = found?;
		let pkt = self.scratch.get(found..)?.first_chunk()?;
		Some((self.position + found as u64, pkt))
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
		let mut at = self.off;
		let mut chunks = Vec::new();
		for &(end, time) in &self.arrivals {
			let end = (end - self.position) as usize;
			if end > at {
				chunks.push((Bytes::copy_from_slice(&self.scratch[at..end]), time));
				at = end;
			}
		}
		chunks
	}

	/// Drop the framed input, keeping what is left for the next push. Once every whole packet is
	/// read, the checks are graded through the last chunk's arrival.
	pub fn drain(&mut self) {
		if self.front().is_none() {
			self.programs.settle();
		}
		self.health.drained(&self.scratch, self.off);
		self.scratch.drain(..self.off);
		self.position += self.off as u64;
		self.off = 0;
		// Input a resync skipped frames no packet, so its chunks would otherwise linger.
		while self.arrivals.front().is_some_and(|&(end, ..)| end <= self.position) {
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
		self.off = 0;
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
