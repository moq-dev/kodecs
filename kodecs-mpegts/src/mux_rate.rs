//! Measuring a transport stream's multiplex rate from its PCR clock.
//!
//! A constant-rate multiplexer paces its packets on the PCR clock, so the packets
//! between two PCRs over the ticks between them is the rate of the whole
//! multiplex, stuffing included. [`Meter`] takes every PCR on the clock PID, with
//! the input's packet count at it. Every half second of the PCR's own time ends a sample, and
//! the last two seconds of them are a window. Receivers that join the same stream at different PCRs
//! thus judge the same windows.
//!
//! A window publishes a rate only if its samples agree and few PCR intervals are bursts or dips
//! outside their sample's pace. Hardware jitter makes some, but frame-paced VBR, which can have
//! identical sample averages, makes one in every cadence.
//! A window that holds no constant rate finds the multiplex [`Variable`](Verdict::Variable).
//! A clock break restarts measurement but keeps the verdict until the next window
//! confirms or replaces it.

use crate::engine;
use crate::work::work;

/// The PCR clock, in Hz.
const PCR_HZ: u64 = 27_000_000;
/// Bits per transport packet.
pub const PACKET_BITS: u64 = 188 * 8;
/// The 33-bit base times 300 plus the 9-bit extension: the PCR wraps here.
pub const PCR_WRAP: u64 = (1 << 33) * 300;
/// A sample ends at each multiple of this PCR time.
const SAMPLE: u64 = PCR_HZ / 2;
/// How much PCR time one window spans.
const WINDOW: u64 = 4 * SAMPLE;
/// How long a consumer that needs the rate waits for one to be recorded: the rest of the sample that
/// it joins in, and then the window that measures it. A source that has not recorded one by then has none, or the consumer takes it up when it
/// does.
pub const WAIT: std::time::Duration = std::time::Duration::from_nanos((SAMPLE + WINDOW) * 1_000_000_000 / PCR_HZ);
/// A PCR interval longer than this is a gap or a wrap gone wrong, not a sample:
/// TR 101 290 already flags anything over 100 ms.
pub const MAX_INTERVAL: u64 = PCR_HZ;

/// What the windows judged so far say of the multiplex's rate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Verdict {
	/// No window has completed.
	#[default]
	Unmeasured,
	/// The last window to settle it held no constant rate.
	Variable,
	/// Constant, at this many bits per second.
	Constant(u64),
}

impl Verdict {
	/// The rate the packets are paced at, `None` unless measured as constant.
	pub fn constant(self) -> Option<u64> {
		match self {
			Self::Constant(rate) => Some(rate),
			Self::Unmeasured | Self::Variable => None,
		}
	}
}

impl Verdict {
	pub(crate) fn of(pace: engine::Pace) -> Self {
		match pace {
			engine::Pace::Unmeasured => Self::Unmeasured,
			engine::Pace::Variable => Self::Variable,
			engine::Pace::Constant(rate) => Self::Constant(rate),
		}
	}

	pub(crate) fn pace(self) -> engine::Pace {
		match self {
			Self::Unmeasured => engine::Pace::Unmeasured,
			Self::Variable => engine::Pace::Variable,
			Self::Constant(rate) => engine::Pace::Constant(rate),
		}
	}
}

/// Tracks the multiplex rate and the verdict currently recorded for it.
#[derive(Clone)]
pub struct Meter(engine::Meter);

impl Default for Meter {
	fn default() -> Self {
		Self::judged(Verdict::Unmeasured)
	}
}

impl Meter {
	/// A meter whose caller already recorded `published`, measured on this multiplex before,
	/// which the next windows confirm or replace. `None` or zero is [`Verdict::Unmeasured`].
	pub fn measured(published: Option<u64>) -> Self {
		Self::judged(published.map_or(Verdict::Unmeasured, Verdict::Constant))
	}

	/// A meter whose caller already recorded `verdict` on this multiplex, which the next windows
	/// confirm or replace. A constant rate of zero is [`Verdict::Unmeasured`].
	pub fn judged(verdict: Verdict) -> Self {
		Self(engine::Meter::judged(verdict.pace()))
	}

	/// The constant rate measured on the transport, `None` before a window completes and on a
	/// multiplex without one: [`verdict`](Self::verdict) tells them apart.
	pub fn published(&self) -> Option<u64> {
		self.verdict().constant()
	}

	/// What the windows judged so far say of the rate.
	pub fn verdict(&self) -> Verdict {
		Verdict::of(self.0.pace())
	}

	/// Whether a PCR has started measurement on this import's clock.
	pub fn started(&self) -> bool {
		self.0.started()
	}

	/// A PCR arrived on the clock PID, carried by packet number `packets` of the input,
	/// counting every PID and null stuffing. Returns whether [`published`](Self::published)
	/// changed.
	pub fn pcr(&mut self, pcr: u64, packets: u64) -> bool {
		work(1);
		self.0.pcr(pcr, packets)
	}

	/// The clock PID declared a system time-base discontinuity, or the clock PID
	/// itself changed. No interval spans it, so the window starts over, but the verdict
	/// stands until a window after it judges it: the multiplex's packets keep their pace across a
	/// break of the clock stamping them.
	pub fn discontinuity(&mut self) {
		self.0.discontinuity();
	}
}

#[cfg(test)]
mod test;
