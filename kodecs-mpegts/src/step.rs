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

use super::demux::Demux;
use super::error::{Error, Result};
#[cfg(test)]
use super::mux_rate::PCR_WRAP;
#[cfg(test)]
use crate::clock::PCR_HZ;
use crate::clock::ProgramClock;
use crate::engine::{FrontStep, ScanStep, StepKind, StepsCore, StreamList};
use crate::packet::Listing;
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

fn step_of(kind: StepKind) -> Step {
	match kind {
		StepKind::Rewind { by_ns, flagged } => Step::Rewind {
			by: Duration::from_nanos(by_ns),
			flagged,
		},
		StepKind::Leap { by_ns } => Step::Leap {
			by: Duration::from_nanos(by_ns),
		},
		StepKind::Identity {
			transport_stream_id,
			program_number,
		} => Step::Identity {
			transport_stream_id,
			program_number,
		},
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
pub struct Steps {
	core: StepsCore,
}

impl Default for Steps {
	fn default() -> Self {
		Self { core: StepsCore::new() }
	}
}

fn fill_stream_list(list: &mut StreamList, map: &HashMap<Pid, Listing>) -> Result<()> {
	list.clear();
	for (&pid, listing) in map {
		list.push_stream(pid.as_u16(), listing.stream_type, listing.sections)
			.map_err(|_| Error::OutOfMemory)?;
		for desc in &listing.descriptors {
			list.push_desc(desc.tag, &desc.data).map_err(|_| Error::OutOfMemory)?;
		}
	}
	Ok(())
}

impl Steps {
	/// Refresh the cached `timed` bit for each routed PID before triggering or scanning lookahead.
	fn sync_timed(&mut self, timed: &dyn Fn(Pid) -> bool) {
		for i in 0..self.core.seen_len() {
			if let Some(pid) = self.core.seen_pid(i) {
				self.core.set_seen_timed(i, timed(Pid(pid)));
			}
		}
	}

	fn load_base_listed(&mut self, listed: &HashMap<Pid, Listing>) -> Result<()> {
		self.core.clear_base_listed();
		for (&pid, listing) in listed {
			self.core
				.push_base_stream(pid.as_u16(), listing.stream_type, listing.sections)
				.map_err(|_| Error::OutOfMemory)?;
			for desc in &listing.descriptors {
				self.core
					.push_base_desc(desc.tag, &desc.data)
					.map_err(|_| Error::OutOfMemory)?;
			}
		}
		Ok(())
	}

	/// Judge the next packet the import would route on `demux`. After [`crate::Error::OutOfMemory`],
	/// retry without routing the packet. Any incomplete lookahead will be read again.
	pub fn judge(&mut self, demux: &Demux, routes: &Routes) -> Result<Verdict> {
		let Some((pkt, offset, synced, chain)) = demux.front_raw() else {
			return Ok(Verdict::Route);
		};
		let pid = Pid::of(pkt);
		let timed = (routes.timed)(pid);
		let pcr_pid = routes.pcr_pid.map(Pid::as_u16);
		let now = routes.now(demux);
		let (pat_bytes, pat_started, pat_table) = demux.pat_state();

		match self
			.core
			.step_front(
				pkt,
				offset,
				synced,
				chain,
				pcr_pid,
				timed,
				now,
				routes.identity,
				routes.program,
				pat_bytes,
				pat_started,
				pat_table,
			)
			.map_err(|_| Error::OutOfMemory)?
		{
			FrontStep::Route => return Ok(Verdict::Route),
			FrontStep::Restart(step) => return Ok(Verdict::Restart(step_of(step))),
			FrontStep::Trigger {
				change,
				at,
				synced,
				front_pid,
				has_front_pes,
			} => {
				self.sync_timed(routes.timed);
				let steps = self
					.core
					.start_ahead(
						change,
						at,
						synced,
						front_pid,
						has_front_pes,
						pcr_pid,
						routes.pmt_pid.map(Pid::as_u16),
						now,
						demux.core_ref(),
					)
					.map_err(|_| Error::OutOfMemory)?;
				work(steps);
			}
			FrontStep::Scan => {
				self.sync_timed(routes.timed);
			}
		}

		loop {
			match self.core.scan_ahead(
				demux.core_ref(),
				demux.scratch_ref(),
				pkt,
				chain,
				pcr_pid,
				timed,
				now,
				routes.identity,
				routes.program,
				pat_bytes,
				pat_started,
				pat_table,
			) {
				Ok(ScanStep::Hold(steps)) => {
					work(steps);
					return Ok(Verdict::Hold);
				}
				Ok(ScanStep::Route(steps)) => {
					work(steps);
					return Ok(Verdict::Route);
				}
				Ok(ScanStep::Restart(step, steps)) => {
					work(steps);
					return Ok(Verdict::Restart(step_of(step)));
				}
				Ok(ScanStep::NeedListed(steps)) => {
					work(steps);
					if let Err(err) = self.load_base_listed(routes.listed) {
						self.core.abort_ahead();
						return Err(err);
					}
				}
				Err(_) => return Err(Error::OutOfMemory),
			}
		}
	}

	/// No input follows. A step still being judged never completed, so its input routes as
	/// read; returns whether there is any.
	pub fn settle(&mut self) -> bool {
		self.core.settle()
	}

	/// Carry comparable timestamps across a PMT revision. A new PID starts its own header.
	/// On allocation failure, clears stale pre-revision history and surfaces
	/// [`crate::Error::OutOfMemory`] on the next [`Self::judge`].
	pub fn revise(&mut self, old: &HashMap<Pid, Listing>, new: &HashMap<Pid, Listing>) {
		if old == new || (self.core.seen_len() == 0 && self.core.headers_len() == 0) {
			return;
		}
		let mut old_list = StreamList::new();
		let mut new_list = StreamList::new();
		if fill_stream_list(&mut old_list, old).is_err()
			|| fill_stream_list(&mut new_list, new).is_err()
			|| self.core.revise(&old_list, &new_list).is_err()
		{
			self.core.mark_revise_oom();
		}
	}
}

#[cfg(test)]
mod test;
