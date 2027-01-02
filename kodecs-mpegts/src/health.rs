//! The ETSI TR 101 290 checks for transport streams.
//!
//! Counters only, at the fixed limits of TR 101 290 V1.4.1: nothing here decides what is
//! published, and nothing is configured. A [`Demux`](crate::demux::Demux) grades every packet once,
//! however many programs read it, and [`Demux::errors`](crate::demux::Demux::errors) is the only
//! count. The clock and whatever joins sections or PES take its continuity verdict, so they cannot
//! disagree with the counter about which packets broke a chain.

use std::collections::BTreeMap;

use rustc_hash::FxHashMap;

use crate::Pid;
#[cfg(test)]
use crate::clock::PCR_HZ;
#[cfg(test)]
use crate::engine::Grid;
use crate::engine::{self, Continuity};

/// `PTS_error`: 700 ms.
#[cfg(test)]
pub(crate) const PTS_LIMIT: u64 = PCR_HZ * 7 / 10;
/// ISO/IEC 13818-1 G.1: sync is lost after two consecutive corrupt sync bytes, and acquired
/// after five consecutive correct ones.
#[cfg(test)]
const SYNC_ACQUIRED: u8 = 5;

/// What was counted, the per-PID checks by PID.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Errors {
	pub(crate) ts_sync_loss: u64,
	pub(crate) sync_byte_error: u64,
	pub(crate) pat_error: u64,
	pub(crate) pids: BTreeMap<Pid, PidErrors>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
/// TR 101 290 counters for one PID.
pub struct PidErrors {
	/// Packets with a continuity error.
	pub continuity_count_error: u64,
	/// Packets marked with the transport error indicator.
	pub transport_error: u64,
	/// Missed or malformed PMT occurrences.
	pub pmt_error: u64,
	/// Excessive intervals between PCRs.
	pub pcr_repetition_error: u64,
	/// Unsignalled jumps of the PCR.
	pub pcr_discontinuity_indicator_error: u64,
	/// Missed PTS intervals.
	pub pts_error: u64,
}

impl Errors {
	/// All per-PID counters, including table and clock PIDs.
	pub fn pids(&self) -> &BTreeMap<Pid, PidErrors> {
		&self.pids
	}

	/// Transport-wide counters, summing each PID once.
	pub fn totals(&self) -> Totals {
		let sum = |field: fn(&PidErrors) -> u64| self.pids.values().map(field).fold(0, u64::saturating_add);
		Totals {
			ts_sync_loss: self.ts_sync_loss,
			sync_byte_error: self.sync_byte_error,
			pat_error: self.pat_error,
			continuity_count_error: sum(|pid| pid.continuity_count_error),
			transport_error: sum(|pid| pid.transport_error),
			pmt_error: sum(|pid| pid.pmt_error),
			pcr_repetition_error: sum(|pid| pid.pcr_repetition_error),
			pcr_discontinuity_indicator_error: sum(|pid| pid.pcr_discontinuity_indicator_error),
			pts_error: sum(|pid| pid.pts_error),
		}
	}

	fn pid(&mut self, pid: Pid) -> &mut PidErrors {
		self.pids.entry(pid).or_default()
	}

	/// Add `count` to one of `pid`'s checks, leaving a PID with nothing to count out.
	pub(crate) fn count(&mut self, pid: Pid, count: u64, check: impl Fn(&mut PidErrors) -> &mut u64) {
		if count > 0 {
			add(check(self.pid(pid)), count);
		}
	}
}

fn add(counter: &mut u64, count: u64) {
	*counter = counter.saturating_add(count);
}

impl Default for Continuity {
	fn default() -> Self {
		Self::new()
	}
}

#[cfg(test)]
impl Default for Grid {
	fn default() -> Self {
		Self::new()
	}
}

/// The TR 101 290 checks that read packets alone: sync and per-PID continuity. One per input,
/// however many programs read it. A [`Demux`](crate::demux::Demux) keeps one; use it directly only
/// where no `Demux` reads the packets.
#[derive(Default)]
pub struct Multiplex {
	errors: Errors,
	continuity: FxHashMap<Pid, Continuity>,
}

impl Multiplex {
	/// Accumulated transport errors.
	pub fn errors(&self) -> &Errors {
		&self.errors
	}

	/// Grade one packet's continuity, and say what it means for the bytes already accumulated
	/// for its PID.
	///
	/// A packet with `transport_error_indicator` set counts `Transport_error` and nothing else:
	/// TR 101 290 derives no further error from it.
	pub fn packet(&mut self, pkt: &[u8; crate::packet::PACKET_SIZE]) -> Continuation {
		let pid = Pid::of(pkt);
		if pkt[1] & 0x80 != 0 {
			self.errors.count(pid, 1, |pid| &mut pid.transport_error);
		}
		if pid == Pid::NULL {
			return Continuation::Contiguous;
		}
		let (chain, cc_error) = self.continuity.entry(pid).or_default().observe(pkt);
		if cc_error {
			self.errors.count(pid, 1, |pid| &mut pid.continuity_count_error);
		}
		Continuation::of(chain)
	}

	/// `pid` changed route: forget the chain behind it, so the new route's first packet is not
	/// judged against bytes it never accumulated. Drop whatever was accumulating on it too: the
	/// next packet no longer says whether it follows on.
	pub fn restart(&mut self, pid: Pid) {
		self.continuity.remove(&pid);
	}
}

/// `TS_sync_loss` and `Sync_byte_error`, on a grid of its own.
#[cfg(test)]
#[derive(Default)]
struct Sync(Grid);

#[cfg(test)]
impl Sync {
	fn routed(&mut self, buf: &[u8], at: usize, errors: &mut Errors) {
		let slips = self.0.routed(buf, at);
		add(&mut errors.sync_byte_error, slips.bytes);
		add(&mut errors.ts_sync_loss, slips.losses);
	}

	/// Held packets are graded when they route.
	fn drained(&mut self, buf: &[u8], off: usize, errors: &mut Errors) {
		let slips = self.0.drained(buf, off);
		add(&mut errors.sync_byte_error, slips.bytes);
		add(&mut errors.ts_sync_loss, slips.losses);
	}
}

/// What one packet says about the bytes already accumulated for its PID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Continuation {
	/// A retransmission, which may refresh PCR/OPCR. Ignore it entirely to avoid duplicate bytes.
	Duplicate,
	/// Contiguous with the previous payload packet, or without a payload of its own. The counter of
	/// a packet without one is graded, but says nothing of the bytes on either side: a payload lost
	/// before it is [`Continuation::Broken`] at the next payload.
	Contiguous,
	/// A counter gap before a payload, or a declared discontinuity. Whatever was accumulating for this PID is
	/// lost, but this packet's own payload is intact and still worth routing.
	Broken,
	/// The demodulator flagged this packet corrupt. The partial is lost like [`Continuation::Broken`], and
	/// so is the packet: nothing in it can be trusted.
	Corrupt,
}

impl Continuation {
	pub(crate) fn of(chain: engine::Chain) -> Self {
		match chain {
			engine::Chain::Contiguous => Self::Contiguous,
			engine::Chain::Corrupt => Self::Corrupt,
			engine::Chain::Broken => Self::Broken,
			engine::Chain::Duplicate => Self::Duplicate,
		}
	}

	pub(crate) fn chain(self) -> engine::Chain {
		match self {
			Self::Contiguous => engine::Chain::Contiguous,
			Self::Corrupt => engine::Chain::Corrupt,
			Self::Broken => engine::Chain::Broken,
			Self::Duplicate => engine::Chain::Duplicate,
		}
	}
}

/// Transport-wide TR 101 290 counters. PAT and PMT CRC failures are counted separately.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Totals {
	/// 1.1 `TS_sync_loss`: sync lost after two consecutive corrupt sync bytes on the packet
	/// grid, and acquired again after five correct ones (ISO/IEC 13818-1 G.1).
	pub ts_sync_loss: u64,
	/// 1.2 `Sync_byte_error`: a byte other than 0x47 where the grid expects a sync byte, while
	/// in sync.
	pub sync_byte_error: u64,
	/// 1.3 `PAT_error_2`: each 0.5 s of health clock without a PAT section on PID 0, and each
	/// packet on PID 0 that is scrambled or starts a section other than a PAT.
	pub pat_error: u64,
	/// 1.4 `Continuity_count_error`, on every PID but the null PID: a counter gap, or a third
	/// copy of a packet. A gap declared by `discontinuity_indicator`, the one duplicate ISO/IEC
	/// 13818-1 2.4.3.3 permits, and a payload-less packet repeating its counter are not errors.
	/// A payload-less packet with another counter is one, once however often it recurs before the
	/// next payload, and that payload is not a second if it follows on that counter.
	/// A loss of exactly 16 packets leaves the counter in step, and only a byte comparison
	/// tells a loss of 15 from a duplicate, so the count is a floor.
	pub continuity_count_error: u64,
	/// 1.5 `PMT_error_2`: each 0.5 s of health clock without a PMT section on a PMT PID the
	/// PAT names, and each scrambled packet on one.
	pub pmt_error: u64,
	/// 2.1 `Transport_error`: packets with `transport_error_indicator` set, on any PID. Such a
	/// packet counts nothing else.
	pub transport_error: u64,
	/// 2.3a `PCR_repetition_error`: consecutive PCR values more than 100 ms apart, or no
	/// advancing PCR for over 100 ms of health clock, counted once until the PCR advances.
	/// When several clocks time each other, the silence limit rises to 200 ms. A clock left
	/// alone keeps that limit until an advancing or resetting PCR starts its next interval.
	/// The health clock follows the PCR and, across a stall, the packets the multiplex carries
	/// at the constant rate the PCR measured, so it grades the encoder's insertion however the
	/// input is batched. Without a measured rate it falls back to arrival, read once per input
	/// chunk, which includes upstream delays. A PCR-bearing signalled discontinuity resets the
	/// outage, and its PCR value difference is not graded.
	pub pcr_repetition_error: u64,
	/// 2.3b `PCR_discontinuity_indicator_error`: consecutive PCR values outside 0 to 100 ms
	/// apart, backwards included, without `discontinuity_indicator`. On values a run of missing
	/// PCRs and an unsignalled jump are the same difference, so a forward step over 100 ms
	/// counts here and as a repetition error both.
	pub pcr_discontinuity_indicator_error: u64,
	/// 2.5 `PTS_error`: each 700 ms of health clock without a PTS on an elementary stream
	/// that has carried one. Verbatim streams are not graded: SCTE-35 and subtitles have no
	/// cadence to hold.
	pub pts_error: u64,
}

#[cfg(test)]
mod test;
