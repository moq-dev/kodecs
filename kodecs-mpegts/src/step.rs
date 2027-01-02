//! Whether the source's clock stepped onto another timeline, or its PAT named another
//! program, either of which ends the import's identity.
//!
//! A contribution switched between two encoders whose clocks were never locked steps every
//! timestamp at once without `discontinuity_indicator`. A caller can start a new timeline at
//! the step to avoid splicing together timestamps from unrelated clocks.
//!
//! The step is judged the way ffmpeg infers an unflagged one: the program clock and every
//! elementary stream that keeps a timestamp cadence step together, forward by more than
//! ten seconds or back by any amount short of the 33-bit wrap. TR 101 290's 100 ms bound would
//! read SRT loss as a step. One clock stepping alone, such as a corrupt PCR or a stream whose
//! PTS jumps, is not a new source and is left to the import. After a flagged break, the
//! streams stepping back is a rewind; one stepping forward splices as before.
//!
//! A PAT naming another `transport_stream_id` or program number is another source too, even
//! when it arrives before the new source's first clock reading. The new identity reads from
//! the packet that completes that PAT, so one spanning packets is read at its next repetition.

use std::borrow::Cow;
use std::collections::HashMap;
use std::time::Duration;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::Pid;

use super::demux::{self, Cursor, Demux};
use super::error::Result;
use super::health::{Continuation, PTS_LIMIT};
#[cfg(test)]
use super::mux_rate::PCR_WRAP;
use super::psi::{Pat, PatUpdate, PesStart, Pmt};
#[cfg(test)]
use crate::clock::PCR_HZ;
use crate::clock::ProgramClock;
use crate::engine::{Ballot, Motion, Outcome, Vote};
use crate::packet::{Listing, PatReader, PmtReader, adaptation_valid, discontinuity_indicator, pcr};
use crate::pes::STAGING_BYTES_MAX;
use crate::work::work;

#[cfg(test)]
const PTS_WRAP: u64 = 1 << 33;

/// How the source changed, ending an import's identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Step {
	/// Back by `by`, after a `discontinuity_indicator` when `flagged`.
	Rewind {
		/// How far back.
		by: Duration,
		/// Whether the clock PID flagged the break.
		flagged: bool,
	},
	/// Forward by `by`, more than 10 s, without a `discontinuity_indicator`.
	Leap {
		/// How far forward.
		by: Duration,
	},
	/// The PAT named another `transport_stream_id` or program number for the imported program.
	Identity {
		/// The new `transport_stream_id`.
		transport_stream_id: u16,
		/// The new program number.
		program_number: u16,
	},
}

impl std::fmt::Display for Step {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Rewind { by, flagged: true } => write!(f, "clock went back {by:?} after a flagged break"),
			Self::Rewind { by, flagged: false } => {
				write!(f, "clock went back {by:?} without a discontinuity_indicator")
			}
			Self::Leap { by } => write!(f, "clock jumped forward {by:?} without a discontinuity_indicator"),
			Self::Identity {
				transport_stream_id,
				program_number,
			} => write!(
				f,
				"PAT named transport_stream_id {transport_stream_id} program {program_number}"
			),
		}
	}
}

/// What the import routes: which packets carry the clocks being watched.
#[non_exhaustive]
pub struct Routes<'a> {
	/// The PID the PMT names for the program clock, which the [`Demux`] keeps.
	pub pcr_pid: Option<Pid>,
	/// Whether a PID routes to an elementary stream whose PES are timestamped.
	pub timed: &'a dyn Fn(Pid) -> bool,
	/// The transport stream and program being read.
	pub identity: Option<(u16, u16)>,
	/// The PID the PAT names for the program's PMT.
	pub pmt_pid: Option<Pid>,
	/// Program number selected from the PAT.
	pub program: Option<u16>,
	/// Current elementary stream listings by PID.
	pub listed: &'a HashMap<Pid, Listing>,
}

/// How a complete PAT affects the program being scanned.
enum Association {
	Unchanged,
	Follow(Pid),
	Restart(Step),
	Invalid,
}

impl<'a> Routes<'a> {
	/// The streams a PMT `listed`, of which `timed` names those whose PES are timestamped, with
	/// nothing else known of the program yet.
	pub fn new(listed: &'a HashMap<Pid, Listing>, timed: &'a dyn Fn(Pid) -> bool) -> Self {
		Self {
			pcr_pid: None,
			timed,
			identity: None,
			pmt_pid: None,
			program: None,
			listed,
		}
	}

	/// The reading of the program's clock.
	fn now(&self, demux: &Demux) -> Option<u64> {
		demux.clock(self.pcr_pid?).map(ProgramClock::elapsed)
	}
}

impl Routes<'_> {
	fn association(&self, pat: &Pat) -> Association {
		match crate::packet::select(self.program, pat) {
			Ok(Some((entry, _))) => {
				let (transport_stream_id, program_number) = (pat.transport_stream_id, entry.program_number);
				if self
					.identity
					.is_some_and(|id| id != (transport_stream_id, program_number))
				{
					Association::Restart(Step::Identity {
						transport_stream_id,
						program_number,
					})
				} else {
					Association::Follow(entry.pmt_pid)
				}
			}
			Ok(None) => Association::Unchanged,
			Err(_) => Association::Invalid,
		}
	}
}

/// What to do with the next packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
	/// Route it.
	Route,
	/// Route nothing yet: a step is being judged on input still to come.
	Hold,
	/// The clock stepped at it: end the identity there.
	Restart(Step),
}

/// Watches the program clock and each timed PID, holding the input while a step is judged.
#[derive(Default)]
pub struct Steps {
	/// The last PCR routed for this program, whichever PID its PMT named then.
	last_pcr: Option<u64>,
	/// Each timed PID's last DTS, or PTS without one, as routed.
	pids: FxHashMap<Pid, Seen>,
	/// Packets before this input offset were judged already, so they route without a lookahead.
	cleared: u64,
	/// The step being judged, from the next packet to route on.
	ahead: Option<Ahead>,
	/// The PES headers begun on the timed PIDs, as routed.
	headers: Headers,
}

/// A PID's last timestamp.
#[derive(Clone, Copy)]
struct Seen {
	/// Raw 90 kHz.
	ticks: u64,
	/// The program clock when it was routed.
	at: Option<u64>,
}

/// The clock readings one packet carries.
#[derive(Default)]
struct Marks {
	/// A `discontinuity_indicator` on the clock PID.
	flagged: bool,
	/// A PCR on the clock PID.
	pcr: Option<u64>,
	/// The DTS, or PTS without one, of a PES header this packet completes on a timed PID.
	pes: Option<u64>,
	/// What it leaves of the header begun on its timed PID.
	begun: Begun,
}

impl Marks {
	fn read(packet: &demux::Ahead, pcr_pid: Option<Pid>, timed: bool, headers: &Headers) -> Self {
		let mut marks = Self::default();
		let pkt = packet.pkt;
		let pid = Pid::of(pkt);
		// A timed PID's header follows every packet the import's does, the damaged ones too.
		if timed {
			(marks.begun, marks.pes) = headers.read(pid, pkt, packet.continuation);
		}
		// A packet the demodulator flagged corrupt, or whose adaptation field overruns itself,
		// says nothing the import trusts.
		if pcr_pid == Some(pid) && pkt[1] & 0x80 == 0 && adaptation_valid(pkt) {
			marks.flagged = discontinuity_indicator(pkt);
			marks.pcr = pcr(pkt);
		}
		marks
	}
}

/// What one packet leaves of the PES header begun on its PID.
#[derive(Default)]
enum Begun {
	/// As it was.
	#[default]
	Kept,
	/// None: it was completed, abandoned or lost.
	Dropped,
	/// These bytes, still short of the header's end.
	Held(Vec<u8>),
}

/// The PES headers begun on each timed PID, so one split across packets still reads.
///
/// Packets join on the import's continuity verdicts, so a retransmission or a loss cannot
/// splice a timestamp out of bytes the import never joins.
#[derive(Clone, Default)]
struct Headers(FxHashMap<Pid, Vec<u8>>);

impl Headers {
	/// What `pkt`, judged `continuation`, leaves of the header on `pid`, and the DTS, or PTS
	/// without one, of a header it completes.
	fn read(
		&self,
		pid: Pid,
		pkt: &[u8; crate::packet::PACKET_SIZE],
		continuation: Continuation,
	) -> (Begun, Option<u64>) {
		use crate::engine::Fragment;
		let begun = self.0.get(&pid);
		let header = match (
			crate::engine::fragment(pkt, continuation.chain(), begun.is_some()),
			begun,
		) {
			(Fragment::Keep, _) => return (Begun::Kept, None),
			// A PES start abandons whatever header was begun before it, where the import ends.
			(Fragment::Start(at), _) => Cow::Borrowed(pkt.get(at..).unwrap_or_default()),
			(Fragment::Join(at), Some(begun)) => Cow::Owned([begun, pkt.get(at..).unwrap_or_default()].concat()),
			(Fragment::Drop | Fragment::Join(_), _) => return (Begun::Dropped, None),
		};
		// The optional fields are at most 255 bytes, so a held header stays small.
		match PesStart::header_len(&header) {
			Ok(len) if header.len() < len => (Begun::Held(header.into_owned()), None),
			Ok(_) => match PesStart::parse(&header) {
				Ok(PesStart {
					pts: Some(pts), dts, ..
				}) => (Begun::Dropped, Some(dts.unwrap_or(pts))),
				_ => (Begun::Dropped, None),
			},
			Err(_) => (Begun::Dropped, None),
		}
	}

	/// Retain what a packet left on `pid`.
	fn apply(&mut self, pid: Pid, begun: Begun) {
		match begun {
			Begun::Kept => {}
			Begun::Dropped => {
				self.0.remove(&pid);
			}
			Begun::Held(header) => {
				self.0.insert(pid, header);
			}
		}
	}
}

/// Map each comparable new stream to its predecessor. Keep unchanged routes first, then
/// pair a moved listing only when exactly one unmatched stream on each side has it.
fn matching(old: &HashMap<Pid, Listing>, new: &HashMap<Pid, Listing>) -> FxHashMap<Pid, Pid> {
	let removed: Vec<_> = old
		.iter()
		.filter(|(pid, listing)| new.get(pid) != Some(listing))
		.collect();
	let added: Vec<_> = new
		.iter()
		.filter(|(pid, listing)| old.get(pid) != Some(listing))
		.collect();
	new.iter()
		.filter_map(|(pid, listing)| {
			if old.get(pid) == Some(listing) {
				return Some((*pid, *pid));
			}
			let mut candidates = removed.iter().filter(|(_, entry)| *entry == listing);
			let (from, _) = candidates.next()?;
			(candidates.next().is_none() && added.iter().filter(|(_, entry)| *entry == listing).count() == 1)
				.then_some((*pid, **from))
		})
		.collect()
}

/// The speculative PMT and the original PID of each stream that still has a counterpart.
struct Remap {
	listed: HashMap<Pid, Listing>,
	origins: FxHashMap<Pid, Pid>,
}

/// A step being judged, from the packet that showed it on.
struct Ahead {
	/// The input offset of that packet, where a new identity starts.
	at: u64,
	/// Bounded state shared with the native step detector.
	ballot: Ballot,
	/// The PIDs that still have to step with it.
	pids: FxHashSet<Pid>,
	/// The PIDs whose first PES since was judged.
	heard: FxHashSet<Pid>,
	/// The PES headers begun on the timed PIDs, as read ahead.
	headers: Headers,
	/// Where to read on from, never before `at`.
	cursor: Cursor,
	/// PAT sections completed while reading ahead, including across input chunks.
	pat: Option<PatReader>,
	/// The PMT PID in force there, with what it has begun.
	pmt: Option<(Pid, PmtReader)>,
	/// Current listings and their PIDs at the trigger, after a revision during lookahead.
	remap: Option<Remap>,
	clock_pid: Option<Pid>,
	/// The step, once every clock confirmed it.
	confirmed: Option<Step>,
}

impl Steps {
	/// Judge the next packet the import would route on `demux`. After [`crate::Error::OutOfMemory`],
	/// retry without routing the packet. Any incomplete lookahead will be read again.
	pub fn judge(&mut self, demux: &Demux, routes: &Routes) -> Result<Verdict> {
		let Some((packet, cursor)) = demux.front() else {
			return Ok(Verdict::Route);
		};
		let at = packet.offset;
		let pid = Pid::of(packet.pkt);
		// The PAT never routes, so every later call peeks it again and repeats the restart. The
		// routes already follow a repeated table, and a packet held was judged before it was.
		if pid == Pid::PAT
			&& self.ahead.is_none()
			&& let Some(PatUpdate::Changed(pat)) = demux.pat_reader()?.read(packet.pkt, packet.continuation, &mut 0)?
			&& let Association::Restart(step) = routes.association(&pat)
		{
			return Ok(Verdict::Restart(step));
		}
		let marks = Marks::read(&packet, routes.pcr_pid, (routes.timed)(pid), &self.headers);

		if routes.pcr_pid.is_none() {
			self.last_pcr = None;
		}
		if self.ahead.is_none() && at >= self.cleared {
			self.ahead = self.trigger(at, pid, &marks, routes, demux, cursor)?;
		}
		let Some(ahead) = &mut self.ahead else {
			self.observe(pid, marks, routes.now(demux));
			return Ok(Verdict::Route);
		};
		if let Some(step) = ahead.confirmed {
			return Ok(Verdict::Restart(step));
		}
		match ahead.scan(demux, routes, self.last_pcr, &self.pids) {
			Err(error) => {
				// Nothing has routed. On retry, scan again from the packet that triggered the step.
				self.ahead = None;
				Err(error)
			}
			Ok(Scan::Restart(step)) => {
				ahead.confirmed = Some(step);
				Ok(Verdict::Restart(step))
			}
			Ok(Scan::Route(cleared)) => {
				self.cleared = cleared;
				self.ahead = None;
				self.observe(pid, marks, routes.now(demux));
				Ok(Verdict::Route)
			}
			Ok(Scan::Hold) => Ok(Verdict::Hold),
		}
	}

	/// No input follows. A step still being judged never completed, so its input routes as
	/// read; returns whether there is any.
	pub fn settle(&mut self) -> bool {
		if self.ahead.as_ref().is_some_and(|ahead| ahead.confirmed.is_none()) {
			self.ahead = None;
			self.cleared = u64::MAX;
			return true;
		}
		false
	}

	/// Carry comparable timestamps across a PMT revision. A new PID starts its own header.
	pub fn revise(&mut self, old: &HashMap<Pid, Listing>, new: &HashMap<Pid, Listing>) {
		if old != new {
			let previous = std::mem::take(&mut self.pids);
			self.pids = matching(old, new)
				.into_iter()
				.filter_map(|(to, from)| Some((to, *previous.get(&from)?)))
				.collect();
			self.headers
				.0
				.retain(|pid, _| old.get(pid).is_some_and(|entry| new.get(pid) == Some(entry)));
		}
	}

	/// Start judging a step at the packet at `at` if it shows one, with the clocks expected to
	/// step with it. `cursor` is locked onto that packet, so the scan reads it again from `at`
	/// rather than from the junk a resync skipped before it.
	fn trigger(
		&self,
		at: u64,
		pid: Pid,
		marks: &Marks,
		routes: &Routes,
		demux: &Demux,
		cursor: Cursor,
	) -> Result<Option<Ahead>> {
		let last_pcr = self.last_pcr;
		let pes = self.pids.get(&pid).map(|last| last.ticks).zip(marks.pes);
		let Some(change) = crate::engine::trigger(marks.flagged, last_pcr, marks.pcr, pes) else {
			return Ok(None);
		};
		work(self.pids.len());
		work(self.headers.0.len());
		// A PID that kept TR 101 290's PTS cadence up to here is expected to step too.
		let mut pids: FxHashSet<Pid> = self
			.pids
			.iter()
			.filter(|(pid, seen)| {
				(routes.timed)(**pid) && crate::engine::cadenced(seen.at, routes.now(demux), PTS_LIMIT)
			})
			.map(|(pid, _)| *pid)
			.collect();
		if marks.pes.is_some() && self.pids.contains_key(&pid) {
			pids.insert(pid);
		}
		let pmt = match routes.pmt_pid {
			Some(pid) => Some((pid, demux.pmt_reader(pid)?)),
			None => None,
		};
		Ok(Some(Ahead {
			at,
			ballot: Ballot {
				change,
				need_pcr: !matches!(change, Motion::Flagged),
				since: None,
				back: None,
			},
			pids,
			heard: FxHashSet::default(),
			headers: self.headers.clone(),
			cursor,
			pat: None,
			pmt,
			remap: None,
			clock_pid: routes.pcr_pid,
			confirmed: None,
		}))
	}

	/// Record the readings of a packet routed.
	fn observe(&mut self, pid: Pid, marks: Marks, now: Option<u64>) {
		if let Some(value) = marks.pcr {
			self.last_pcr = Some(value);
		}
		if let Some(ticks) = marks.pes {
			self.pids.insert(pid, Seen { ticks, at: now });
		}
		self.headers.apply(pid, marks.begun);
	}
}

/// The decision at a speculative cursor. Routing clears the prefix up to the given byte.
enum Scan {
	Hold,
	Route(u64),
	Restart(Step),
}

impl Ahead {
	fn scan(
		&mut self,
		demux: &Demux,
		routes: &Routes,
		last_pcr: Option<u64>,
		pids: &FxHashMap<Pid, Seen>,
	) -> Result<Scan> {
		loop {
			// Held no longer than the import stages bytes awaiting a timestamp.
			if !crate::engine::in_budget(self.at, self.cursor.at, STAGING_BYTES_MAX as u64) {
				return Ok(Scan::Route(self.cursor.at));
			}
			let Some(packet) = demux.peek(&mut self.cursor)? else {
				return Ok(Scan::Hold);
			};
			let (at, pkt) = (packet.offset, packet.pkt);
			let end = self.cursor.at;
			let pid = Pid::of(pkt);
			if pid == Pid::PAT {
				let reader = match &mut self.pat {
					Some(reader) => reader,
					None => self.pat.insert(demux.pat_reader()?),
				};
				if let Some(PatUpdate::Changed(pat)) = reader.read(pkt, packet.continuation, &mut 0)? {
					match routes.association(&pat) {
						Association::Restart(_) | Association::Invalid => {
							// Route the prefix before the actual import processes this PAT.
							return Ok(Scan::Route(at));
						}
						Association::Follow(pmt_pid) if self.pmt.as_ref().is_none_or(|(pid, _)| *pid != pmt_pid) => {
							self.pmt = Some((pmt_pid, PmtReader::default()));
						}
						Association::Unchanged | Association::Follow(_) => {}
					}
				}
			}
			let source = match &self.remap {
				Some(remap) => remap.origins.get(&pid).copied(),
				None => Some(pid),
			};
			let marks = Marks::read(&packet, self.clock_pid, source.is_some_and(routes.timed), &self.headers);

			// Each old route votes at most once, even after a PMT remap.
			let pes = source.and_then(|pid| {
				let last = pids.get(&pid)?;
				let value = marks.pes?;
				(!self.heard.contains(&pid)).then_some((pid, (last.ticks, value)))
			});
			match crate::engine::vote(
				self.ballot,
				marks.flagged,
				last_pcr,
				marks.pcr,
				pes.map(|(_, times)| times),
				PTS_LIMIT,
			) {
				Vote::Reject => return Ok(Scan::Route(end)),
				Vote::Timeout => return Ok(self.verdict(end, true)),
				Vote::Continue(next) => self.ballot = next,
			}
			if let Some((pid, _)) = pes {
				self.heard.insert(pid);
				self.pids.remove(&pid);
			}
			self.headers.apply(pid, marks.begun);

			// The adaptation field belongs to the old routes; this payload's PMT applies after it.
			if let Some((pmt_pid, reader)) = &mut self.pmt
				&& *pmt_pid == pid
			{
				for pmt in reader.read(pkt, packet.continuation, &mut 0)? {
					if pmt.matches(routes.program) {
						let Some(next) =
							crate::engine::revised(self.ballot, pmt.pcr_pid != self.clock_pid, pmt.pcr_pid.is_some())
						else {
							return Ok(Scan::Route(end));
						};
						self.ballot = next;
						self.revise(&pmt, routes)?;
					}
				}
			}

			match self.verdict(end, false) {
				Scan::Hold => {}
				decision => return Ok(decision),
			}
		}
	}

	/// Update the speculative routes without changing what the import will replay.
	fn revise(&mut self, pmt: &Pmt, routes: &Routes) -> Result<()> {
		self.clock_pid = pmt.pcr_pid;
		let new = Listing::table(pmt);
		let old = self.remap.as_ref().map_or(routes.listed, |remap| &remap.listed);
		if *old == new {
			return Ok(());
		}
		// The import restarts each route the revision ends.
		for (pid, _) in old.iter().filter(|(pid, listing)| new.get(pid) != Some(listing)) {
			self.cursor.restart(*pid)?;
		}
		let mut origins = matching(old, &new);
		self.headers.0.retain(|pid, _| origins.get(pid) == Some(pid));
		if let Some(previous) = &self.remap {
			origins.retain(|_, origin| {
				let Some(pid) = previous.origins.get(origin) else {
					return false;
				};
				*origin = *pid;
				true
			});
		}
		let remaining: FxHashSet<_> = origins.values().copied().collect();
		self.pids.retain(|pid| remaining.contains(pid));
		self.remap = Some(Remap { listed: new, origins });
		Ok(())
	}

	fn verdict(&self, end: u64, timeout: bool) -> Scan {
		match crate::engine::verdict(self.ballot, timeout, !self.heard.is_empty(), !self.pids.is_empty()) {
			Outcome::Wait => Scan::Hold,
			Outcome::Route => Scan::Route(end),
			Outcome::Rewind(ns, flagged) => Scan::Restart(Step::Rewind {
				by: Duration::from_nanos(ns),
				flagged,
			}),
			Outcome::Leap(ns) => Scan::Restart(Step::Leap {
				by: Duration::from_nanos(ns),
			}),
		}
	}
}

#[cfg(test)]
mod test;
