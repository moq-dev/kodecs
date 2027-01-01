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

use std::collections::HashMap;
use std::time::Duration;

use crate::Pid;

use super::demux::{Cursor, Demux};
use super::error::{Result, allocated};
use super::health::PTS_LIMIT;
#[cfg(test)]
use super::mux_rate::PCR_WRAP;
use super::psi::{Pat, PatUpdate, Pmt};
#[cfg(test)]
use crate::clock::PCR_HZ;
use crate::clock::ProgramClock;
use crate::engine::{Cadence, Judged, Listed, Lookahead, Marks};
use crate::packet::{Listing, PatReader, PmtReader};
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
	/// The last PCR, each timed PID's last time and the PES headers begun on them, as routed.
	cadence: Cadence,
	/// Packets before this input offset were judged already, so they route without a lookahead.
	cleared: u64,
	/// The step being judged, from the next packet to route on.
	ahead: Option<Ahead>,
}

impl Default for Cadence {
	fn default() -> Self {
		Self::new()
	}
}

/// Both revisions of a program's streams, and how many kinds of listing they have, for the core to
/// compare.
fn compare<'a>(old: &'a HashMap<Pid, Listing>, new: &'a HashMap<Pid, Listing>) -> (Vec<Listed>, Vec<Listed>, usize) {
	let mut kinds: Vec<&'a Listing> = Vec::new();
	let mut list = |listed: &'a HashMap<Pid, Listing>| -> Vec<Listed> {
		(listed.iter())
			.map(|(&pid, listing)| {
				let kind = kinds.iter().position(|&kind| kind == listing).unwrap_or_else(|| {
					kinds.push(listing);
					kinds.len().saturating_sub(1)
				});
				Listed {
					pid: pid.as_u16(),
					kind,
				}
			})
			.collect()
	};
	let (old, new) = (list(old), list(new));
	(old, new, kinds.len())
}

/// Map each comparable new stream to its predecessor, for a model to check the core by.
#[cfg(test)]
pub(crate) fn matching(old: &HashMap<Pid, Listing>, new: &HashMap<Pid, Listing>) -> HashMap<Pid, Pid> {
	let (old, new, kinds) = compare(old, new);
	(allocated(crate::engine::matching(&old, &new, kinds)).into_iter())
		.map(|[to, from]| (Pid(to), Pid(from)))
		.collect()
}

/// A step being judged, from the packet that showed it on.
struct Ahead {
	/// The clocks as read ahead.
	core: Lookahead,
	/// Where to read on from, never before the packet that showed the step.
	cursor: Cursor,
	/// PAT sections completed while reading ahead, including across input chunks.
	pat: Option<PatReader>,
	/// The PMT PID in force there, with what it has begun.
	pmt: Option<(Pid, PmtReader)>,
	/// Current listings, after a revision during lookahead.
	listed: Option<HashMap<Pid, Listing>>,
	/// The step, once every clock confirmed it.
	confirmed: Option<Step>,
}

impl Steps {
	/// Judge the next packet the import would route on `demux`.
	pub fn judge(&mut self, demux: &Demux, routes: &Routes) -> Verdict {
		let Some((packet, cursor)) = demux.front() else {
			return Verdict::Route;
		};
		let at = packet.offset;
		let pid = Pid::of(packet.pkt);
		// The PAT never routes, so every later call peeks it again and repeats the restart. The
		// routes already follow a repeated table, and a packet held was judged before it was.
		if pid == Pid::PAT
			&& self.ahead.is_none()
			&& let Some(PatUpdate::Changed(pat)) = demux.pat_reader().push(packet.pkt, packet.continuation, &mut 0)
			&& let Association::Restart(step) = routes.association(&pat)
		{
			return Verdict::Restart(step);
		}
		let marks = allocated(self.cadence.read(
			packet.pkt,
			pid.as_u16(),
			packet.continuation.chain(),
			routes.pcr_pid == Some(pid),
			(routes.timed)(pid),
		));

		if routes.pcr_pid.is_none() {
			self.cadence.unclock();
		}
		if self.ahead.is_none() && at >= self.cleared {
			self.ahead = self.trigger(at, pid, &marks, routes, demux, cursor);
		}
		if let Some(ahead) = &mut self.ahead {
			if let Some(step) = ahead.confirmed {
				return Verdict::Restart(step);
			}
			match ahead.scan(demux, routes, &self.cadence) {
				Some(Ok(step)) => {
					ahead.confirmed = Some(step);
					return Verdict::Restart(step);
				}
				Some(Err(cleared)) => {
					self.cleared = cleared;
					self.ahead = None;
				}
				None => return Verdict::Hold,
			}
		}
		allocated(self.cadence.observe(pid.as_u16(), marks, routes.now(demux)));
		Verdict::Route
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
			let (old, new, kinds) = compare(old, new);
			allocated(self.cadence.revise(&old, &new, kinds));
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
	) -> Option<Ahead> {
		let change = self.cadence.change(pid.as_u16(), marks)?;
		let (pids, headers) = self.cadence.sizes();
		work(pids);
		work(headers);
		// A PID that kept TR 101 290's PTS cadence up to here is expected to step too.
		let clock = routes.pcr_pid.map(Pid::as_u16);
		let now = routes.now(demux);
		let mut core = allocated(
			self.cadence
				.ahead(at, pid.as_u16(), marks, change, clock, now, PTS_LIMIT),
		);
		for pid in (0..pids).filter_map(|index| self.cadence.pid(index)) {
			if !(routes.timed)(Pid(pid)) {
				core.excuse(pid);
			}
		}
		Some(Ahead {
			core,
			cursor,
			pat: None,
			pmt: routes.pmt_pid.map(|pid| (pid, demux.pmt_reader(pid))),
			listed: None,
			confirmed: None,
		})
	}
}

impl Ahead {
	/// Read on until every clock expected to step has, `Some(Ok)`, or one did not, `Some(Err)`
	/// with the offset judged through. `None` waits for more input.
	fn scan(&mut self, demux: &Demux, routes: &Routes, cadence: &Cadence) -> Option<Result<Step, u64>> {
		loop {
			// Held no longer than the import stages bytes awaiting a timestamp.
			if !self.core.in_budget(self.cursor.at, STAGING_BYTES_MAX as u64) {
				return Some(Err(self.cursor.at));
			}
			let packet = demux.peek(&mut self.cursor)?;
			let (at, pkt) = (packet.offset, packet.pkt);
			// Where the packet ends.
			let end = self.cursor.at;
			let pid = Pid::of(pkt);
			if pid == Pid::PAT
				&& let Some(PatUpdate::Changed(pat)) =
					self.pat
						.get_or_insert_with(|| demux.pat_reader())
						.push(pkt, packet.continuation, &mut 0)
			{
				match routes.association(&pat) {
					Association::Restart(_) | Association::Invalid => {
						// Route the prefix before the actual import processes this PAT.
						return Some(Err(at));
					}
					Association::Follow(pmt_pid) if self.pmt.as_ref().is_none_or(|(pid, _)| *pid != pmt_pid) => {
						self.pmt = Some((pmt_pid, PmtReader::default()));
					}
					Association::Unchanged | Association::Follow(_) => {}
				}
			}
			let origin = self.core.origin(pid.as_u16()).filter(|&pid| (routes.timed)(Pid(pid)));
			let chain = packet.continuation.chain();
			let judged = self.core.read(cadence, pkt, pid.as_u16(), chain, origin, PTS_LIMIT);
			if let Some(result) = verdict(allocated(judged), end) {
				return Some(result);
			}

			// The adaptation field belongs to the old routes; this payload's PMT applies after it.
			if let Some((pmt_pid, reader)) = &mut self.pmt
				&& *pmt_pid == pid
			{
				for pmt in allocated(reader.read(pkt, packet.continuation, &mut 0)) {
					if pmt.matches(routes.program) {
						if !self.core.reclock(pmt.pcr_pid.map(Pid::as_u16)) {
							return Some(Err(end));
						}
						self.revise(&pmt, routes);
					}
				}
			}

			if let Some(result) = verdict(self.core.judge(), end) {
				return Some(result);
			}
		}
	}

	/// Update the speculative routes without changing what the import will replay.
	fn revise(&mut self, pmt: &Pmt, routes: &Routes) {
		let new = Listing::table(pmt);
		let old = self.listed.as_ref().unwrap_or(routes.listed);
		if *old == new {
			return;
		}
		// The import restarts each route the revision ends.
		for (pid, _) in old.iter().filter(|(pid, listing)| new.get(pid) != Some(listing)) {
			self.cursor.restart(*pid);
		}
		let (before, after, kinds) = compare(old, &new);
		allocated(self.core.revise(&before, &after, kinds));
		self.listed = Some(new);
	}
}

/// What a step being judged came to at input offset `end`, or `None` to read on.
fn verdict(judged: Judged, end: u64) -> Option<Result<Step, u64>> {
	match judged {
		Judged::Wait => None,
		Judged::Route => Some(Err(end)),
		Judged::Rewind(ns, flagged) => Some(Ok(Step::Rewind {
			by: Duration::from_nanos(ns),
			flagged,
		})),
		Judged::Leap(ns) => Some(Ok(Step::Leap {
			by: Duration::from_nanos(ns),
		})),
	}
}

#[cfg(test)]
mod test;
