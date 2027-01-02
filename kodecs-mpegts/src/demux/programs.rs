//! Thin Rust clock and CRC-warning shell for the multiplex's programs.
//! Routing, PMT section assembly, and TR 101 290 interval state live in `demux.rt` and `health.rt`.

use std::collections::BTreeMap;

use rustc_hash::FxHashMap;

use crate::Pid;
use crate::clock::{Pcr, ProgramClock};
use crate::engine::ClockAction;
use crate::mux_rate::Verdict;

/// Per-PID program clocks (wrapping Rust `Instant`/`SystemTime` in `Pcr`) and public CRC counts.
#[derive(Default)]
pub(super) struct Programs {
	/// PSI sections dropped for a bad CRC, by PID.
	crc_errors: BTreeMap<Pid, u64>,
	/// The clock of each PID that has carried a PCR or been named by a PMT.
	clocks: FxHashMap<Pid, ProgramClock>,
	/// What was known of the multiplex rate before, which each clock starts from.
	pub verdict: Verdict,
}

impl Programs {
	pub fn clocks(&self) -> &FxHashMap<Pid, ProgramClock> {
		&self.clocks
	}

	pub fn crc_errors(&self) -> &BTreeMap<Pid, u64> {
		&self.crc_errors
	}

	/// Apply a PCR or discontinuity on `pid`, returning the clock's step and rate for health grading.
	pub fn pcr(
		&mut self,
		pid: Pid,
		raw: Option<u64>,
		broken: bool,
		count: u64,
		reference: Option<Pid>,
		at: impl FnOnce() -> Pcr,
	) -> Option<(Pcr, crate::clock::Step, Option<u64>)> {
		if broken && let Some(clock) = self.clocks.get_mut(&pid) {
			clock.discontinuity();
		}
		let pcr = Pcr { raw: raw?, ..at() };
		if !self.clocks.contains_key(&pid) {
			self.clocks.insert(pid, self.start(pid, count, reference));
		}
		let clock = self.clocks.get_mut(&pid)?;
		let step = clock.step(pcr);
		let rate = clock.rate();
		Some((pcr, step, rate))
	}

	/// Apply one clock action emitted by `DemuxCore`.
	pub fn apply_clock(&mut self, action: ClockAction, count: u64, reference: Option<Pid>) {
		match action {
			ClockAction::Transfer(old, next) => self.transfer(old.map(Pid), Pid(next), count, reference),
			ClockAction::DropClock(pid) => {
				if let Some(clock) = self.clocks.get_mut(&Pid(pid)) {
					clock.end();
				}
			}
		}
	}

	/// Count `sections` dropped on `pid` for a bad CRC and log if the core's rate limiter fired.
	pub fn record_corrupt(&mut self, pid: Pid, sections: u64, warn_suppressed: Option<u64>) {
		if sections == 0 {
			return;
		}
		let errors = self.crc_errors.entry(pid).or_default();
		*errors = errors.saturating_add(sections);
		let errors = *errors;
		if let Some(suppressed) = warn_suppressed {
			tracing::warn!(
				pid = pid.as_u16(),
				errors,
				suppressed,
				"dropped a PSI section with a bad CRC"
			);
		}
	}

	fn start(&self, pid: Pid, count: u64, reference: Option<Pid>) -> ProgramClock {
		let reference = reference.and_then(|pid| self.clocks.get(&pid));
		let elapsed = reference.map_or(0, |clock| clock.at(count));
		let verdict = reference.map_or(self.verdict, ProgramClock::verdict);
		ProgramClock::new(pid, elapsed, verdict)
	}

	fn transfer(&mut self, old: Option<Pid>, pid: Pid, count: u64, reference: Option<Pid>) {
		let from = old.and_then(|pid| self.clocks.get(&pid)).map(|from| from.moved(pid));
		match (self.clocks.get_mut(&pid), from) {
			(Some(clock), Some(from)) => clock.catch_up(&from, count),
			(Some(_), None) => {}
			(None, from) => {
				let clock = from.unwrap_or_else(|| self.start(pid, count, reference));
				self.clocks.insert(pid, clock);
			}
		}
	}
}

#[cfg(test)]
mod test;
