//! Bounded warning bursts for damaged transport units.

use std::time::Instant;

use crate::Pid;
use crate::engine::{Flushed, LogCore};

/// Rate-limited summaries of dropped units, keyed by PID.
pub struct Log {
	core: LogCore,
	origin: Option<Instant>,
}

impl Default for Log {
	fn default() -> Self {
		Self {
			core: LogCore::new(),
			origin: None,
		}
	}
}

fn emit_flushed(flushed: &Flushed) {
	for index in 0..flushed.len() {
		if let Some((pid, count)) = flushed.entry(index) {
			tracing::warn!(pid, count, "TS damaged-unit summary");
		}
	}
}

impl Log {
	fn nanos(&mut self, now: Instant) -> u128 {
		let origin = *self.origin.get_or_insert(now);
		match now.checked_duration_since(origin) {
			Some(elapsed) => elapsed.as_nanos(),
			None => {
				self.core.shift(origin.duration_since(now).as_nanos());
				self.origin = Some(now);
				0
			}
		}
	}

	/// Record one damaged unit at the supplied monotonic time.
	pub fn record(&mut self, pid: Pid, error: &impl std::fmt::Display, now: Instant) {
		let at = self.nanos(now);
		if let Ok((flushed, first)) = self.core.record(pid.as_u16(), at) {
			emit_flushed(&flushed);
			if first {
				tracing::warn!(pid = pid.as_u16(), count = 1, %error, "dropped a damaged TS unit");
			}
		}
	}

	/// Report pending counts at the end of each warning interval.
	pub fn flush(&mut self, now: Instant) {
		let at = self.nanos(now);
		if let Ok(flushed) = self.core.flush(at) {
			emit_flushed(&flushed);
		}
	}
}

impl Drop for Log {
	// Input can end through finish, a drop, or an error, so the final burst summarizes on drop.
	fn drop(&mut self) {
		for index in 0..self.core.len() {
			if let Some((pid, count)) = self.core.take_pending(index) {
				tracing::warn!(pid, count, "TS damaged-unit summary");
			}
		}
	}
}
