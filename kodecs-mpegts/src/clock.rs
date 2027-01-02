//! The program clock, and what is timed on it.
use crate::Pid;
use crate::engine;
pub(crate) use crate::engine::Step;
use crate::mux_rate::Verdict;
use rustc_hash::FxHashMap;
use std::collections::VecDeque;
use std::time::{Duration, Instant, SystemTime};
/// The PCR clock, in Hz.
pub const PCR_HZ: u64 = 27_000_000;
/// PCR ticks in a microsecond.
pub const TICKS_PER_MICRO: u64 = PCR_HZ / 1_000_000;

/// The bytes a PCR sits into its packet: four of header, the adaptation field's length and flags,
/// and the five bytes the 33-bit base ends in.
pub const PCR_OFFSET: u64 = 10;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// A byte position paired with a sample of the unwrapped PCR.
pub struct Sample {
	/// Where the PCR's byte sits in the input.
	pub at: u64,
	/// The unwrapped PCR, in 27 MHz ticks.
	pub ticks: u64,
}
/// The PCR time of the byte at `at`, from the PCRs of its timebase.
///
/// Interpolated between the two PCRs either side of it; extrapolated at the rate of the nearest
/// interval when it lies before the timebase's first PCR or after its last. With a single PCR
/// there is no rate, and the byte takes that PCR's time.
/// Returns `None` without a sample, or for a reversed or empty interpolation interval.
pub fn locate(at: u64, samples: &VecDeque<Sample>) -> Option<u64> {
	let last = samples.back()?;
	let mut pairs = samples.iter().zip(samples.iter().skip(1));
	let Some((a, b)) = pairs.clone().find(|(_, b)| at < b.at).or_else(|| pairs.next_back()) else {
		return Some(last.ticks);
	};
	along(at, *a, *b)
}

/// The PCR time of the byte at `at` on the line through `a` and `b`.
fn along(at: u64, a: Sample, b: Sample) -> Option<u64> {
	crate::engine::along(at, a.at, a.ticks, b.at, b.ticks)
}

/// The PCR ticks from `from` forward to `to`, through the wrap: a step back reads as most of the
/// period.
pub fn step(from: u64, to: u64) -> u64 {
	crate::engine::forward(from, to, true)
}

/// A PCR step that belongs to another clock instead of extending this one: any a
/// `discontinuity_indicator` declares, and any back or too far forward to be elapsed time. A
/// step back wraps to more than half the period, far past the leap threshold.
pub fn splice(step: u64, flagged: bool) -> bool {
	crate::engine::splice(step, flagged)
}

/// A PCR, and the packet that carried it.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct Pcr {
	/// The 42-bit PCR in 27 MHz ticks, wrapped.
	pub raw: u64,
	/// The input offset of the PCR's reference byte, [`PCR_OFFSET`] into its packet.
	pub at: u64,
	/// Packets framed through its own, every PID and null stuffing included.
	pub count: u64,
	/// When the chunk that completed its packet arrived.
	pub arrival: Instant,
	/// When the transport says that chunk was sent.
	pub sent: Option<SystemTime>,
}

impl Pcr {
	/// The PCR `raw` of the packet at input offset `offset`, the `count`th framed, which arrived at
	/// `arrival`.
	pub fn new(raw: u64, offset: u64, count: u64, arrival: Instant) -> Self {
		Self {
			raw,
			at: offset.saturating_add(PCR_OFFSET),
			count,
			arrival,
			sent: None,
		}
	}
}

/// The clock one PID's PCRs count, which everything a program times shares.
///
/// A [`Demux`](crate::demux::Demux) keeps one for each PID that carries a PCR or that a PMT names,
/// and programs read it there. It answers three questions:
///
/// - **When was this byte sent?** [`span`](Self::span) places a PES or section between the PCRs
///   either side of it, on the timebase it started in. A flagged break, a step back or a leap of
///   more than 10 s ends a timebase ([`splice`]).
/// - **How long has the program run?** [`elapsed`](Self::elapsed) sums the PCR step by step, so
///   the wrap, a break or one corrupt value never jumps it. A step that measures nothing counts
///   the packets it spans, at the pace measured since the last break, once that covers 1 s.
/// - **How fast is the multiplex?** [`rate`](Self::rate) is its constant rate, if it has one.
#[derive(Clone)]
pub struct ProgramClock {
	last: Option<Pcr>,
	core: engine::Program,
}

impl Default for ProgramClock {
	fn default() -> Self {
		Self::new(Pid::PAT, 0, Verdict::Unmeasured)
	}
}

impl ProgramClock {
	/// The clock on `pid`, reading `elapsed` before its first PCR, on a multiplex whose rate already
	/// has a `verdict`. Its generations are its own among the clocks of other PIDs.
	pub(crate) fn new(pid: Pid, elapsed: u64, verdict: Verdict) -> Self {
		Self {
			last: None,
			core: engine::Program::new(pid.as_u16(), elapsed, verdict.pace()),
		}
	}

	/// This clock moved to `pid`, whose first PCR reads as one after a break.
	pub(crate) fn moved(&self, pid: Pid) -> Self {
		Self {
			last: self.last,
			core: self.core.moved(pid.as_u16()),
		}
	}

	/// A program that read `from` until packet `count` now reads this clock, which never runs back.
	pub(crate) fn catch_up(&mut self, from: &Self, count: u64) {
		self.core.catch_up(&from.core, count);
	}

	/// The next PCR. Call [`discontinuity`](Self::discontinuity) first if its packet flags one.
	pub fn pcr(&mut self, pcr: Pcr) {
		self.step(pcr);
	}

	/// [`pcr`](Self::pcr), saying how it stepped.
	pub(crate) fn step(&mut self, pcr: Pcr) -> Step {
		self.last = Some(pcr);
		self.core.step(pcr.raw, pcr.at, pcr.count)
	}

	/// The clock's PID flagged a `discontinuity_indicator`: the next PCR starts another timebase.
	pub fn discontinuity(&mut self) {
		self.core.discontinuity();
	}

	/// End the timebase: what comes later is not placed after what was extrapolated on it.
	pub(crate) fn end(&mut self) {
		self.core.end();
	}

	/// The last PCR.
	pub fn last(&self) -> Option<Pcr> {
		self.last
	}

	/// How long the clock has run, in 27 MHz ticks, at its last PCR.
	///
	/// The clocks of one [`Demux`](crate::demux::Demux) count from about the same point of the
	/// input, and a program whose PMT moves its PCR to another PID never reads less there.
	pub fn elapsed(&self) -> u64 {
		self.core.elapsed()
	}

	/// [`elapsed`](Self::elapsed) at input packet `count`, which runs on past the last PCR once the
	/// interval since outlasts any valid one (1 s) at the pace measured. A PCR may close a
	/// shorter one yet, and a burst must not run the clock ahead of it.
	pub fn at(&self, count: u64) -> u64 {
		self.core.at(count)
	}

	/// The constant rate of the multiplex, in bits per second, if it has one: see
	/// [`mux_rate`](crate::mux_rate).
	pub fn rate(&self) -> Option<u64> {
		self.verdict().constant()
	}

	/// What is known of that rate: whether a multiplex without one is variable, or has yet to be
	/// measured.
	pub fn verdict(&self) -> Verdict {
		Verdict::of(self.core.pace())
	}

	/// Which timebase is running. No two of one [`Demux`](crate::demux::Demux)'s clocks share a
	/// value.
	pub fn generation(&self) -> u64 {
		self.core.generation()
	}

	pub(crate) fn core(&self) -> &engine::Program {
		&self.core
	}

	/// A PES or section whose first byte sits at input offset `at`, after the last PCR;
	/// `None` before the timebase's first.
	pub fn span(&self, at: u64) -> Option<Span> {
		self.core.span(at).map(Span)
	}
}

/// Where a PES or section starts in the input, and the program clock there once known.
#[derive(Clone, Copy)]
pub struct Span(engine::Place);

impl From<engine::Place> for Span {
	fn from(place: engine::Place) -> Self {
		Self(place)
	}
}

impl Span {
	pub(crate) fn core(self) -> engine::Place {
		self.0
	}

	/// The [`ProgramClock::generation`] it started in.
	pub fn generation(&self) -> u64 {
		self.0.generation()
	}

	/// The program clock at its first byte, in its timebase's unwrapped 27 MHz ticks, once
	/// [placed](Self::place) or [settled](Self::settle).
	pub fn ticks(&self) -> Option<u64> {
		self.0.ticks()
	}

	/// Place it if `clock`, the one it started on, now can: between the PCRs either side of it, or
	/// where its timebase ended before another PCR, past the last two. Call it at every PCR and
	/// break of the clock.
	pub fn place(&mut self, clock: &ProgramClock) {
		self.0.place(&clock.core);
	}

	/// [`place`](Self::place) it with no PCR to come, as when the input ends or the program takes
	/// its clock from another PID: extrapolate from the last two.
	pub fn settle(&mut self, clock: &ProgramClock) {
		self.0.settle(&clock.core);
	}
}

/// How long each elementary stream has gone without delivering an access unit.
///
/// Measured on the program clock ([`ProgramClock::elapsed`]), so it runs straight through the
/// 33-bit wrap, a signalled time-base reset and a corrupt PCR instead of jumping with them. Not
/// the media clock: that follows the video PTS, and stops with the very stream this catches. Each
/// call takes the clock's reading then, or `None` for a program without one. An exporter passes
/// the [`step`]s of the PCR it writes, summed.
#[derive(Default)]
pub struct Liveness {
	/// Kept per PID rather than per route, so a PMT remap carries the counts.
	streams: FxHashMap<Pid, engine::Quiet>,
}

impl Liveness {
	/// The PMT declared `pid`. Its silence counts from here until it delivers.
	pub fn register(&mut self, pid: Pid, now: Option<u64>) {
		let quiet = self.streams.entry(pid);
		quiet.or_insert_with(|| engine::Quiet::new(now)).register(now);
	}

	/// The route on `pid` ended. Until a PMT declares it again it is not silent, only gone.
	pub fn retire(&mut self, pid: Pid) {
		if let Some(quiet) = self.streams.get_mut(&pid) {
			quiet.retire();
		}
	}

	/// `pid` delivered `units` access units just now.
	pub fn delivered(&mut self, pid: Pid, units: u64, now: Option<u64>) {
		if units > 0
			&& let Some(quiet) = self.streams.get_mut(&pid)
		{
			quiet.delivered(units, now);
		}
	}

	/// `pid`'s access units and how long it has been quiet, or `None` for one gone or without a
	/// clock to time it since.
	pub fn stream(&self, pid: Pid, now: Option<u64>) -> (u64, Option<Duration>) {
		self.streams.get(&pid).map_or((0, None), |quiet| {
			(quiet.units(), quiet.nanos(now).map(Duration::from_nanos))
		})
	}
}
/// Tracks the wrap-around of the 33-bit, 90 kHz PTS field so timestamps stay
/// monotonic across the ~26.5 hour wrap period.
///
/// A flagged clock break keeps the history: a forward jump across the wrap lands in the next
/// one, as the passthrough's PCR count does, while a step back of under half a wrap still reads
/// as the rewind it is. That holds before the first wrap too: a stream still behind a wrap the
/// first PTS already crossed (an import started while audio and video straddle it) reads as
/// negative, before the broadcast clock's zero, rather than a whole wrap ahead.
pub struct PtsUnwrap(engine::Unwrap);

impl Default for PtsUnwrap {
	fn default() -> Self {
		Self(engine::Unwrap::new())
	}
}

impl PtsUnwrap {
	/// Unwrap `raw` and make it the history the next reading follows.
	pub fn unwrap(&mut self, raw: u64) -> i64 {
		self.0.unwrap(raw)
	}

	/// Unwrap the PTS `raw`, or `None`, leaving the history as it was, for one that reads before
	/// the broadcast clock's zero: a straggler behind a wrap the first PTS already crossed.
	pub fn pts(&mut self, raw: u64) -> Option<u64> {
		self.0.pts(raw)
	}

	/// `raw`, a 27 MHz PCR, in the wrap nearest the last PTS, or in the current one before any:
	/// signed, since a PCR just behind a wrap the PTS already crossed lands in the one before.
	pub fn pcr(&self, raw: u64) -> i128 {
		self.0.pcr(raw)
	}
}

#[cfg(test)]
mod test;
