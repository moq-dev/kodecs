//! The program clock, and what is timed on it.
use crate::Pid;
use crate::mux_rate::{MAX_INTERVAL, Meter, PCR_WRAP};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant, SystemTime};
/// The PCR clock, in Hz.
pub const PCR_HZ: u64 = 27_000_000;
/// PCR ticks in a microsecond.
pub const TICKS_PER_MICRO: u64 = PCR_HZ / 1_000_000;

/// The longest step forward taken as elapsed time, in PCR ticks: the media-aware import's
/// [`LEAP`](super::step::LEAP).
const LEAP_TICKS: u64 = super::step::LEAP.as_micros() as u64 * TICKS_PER_MICRO;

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
#[expect(
	clippy::arithmetic_side_effects,
	reason = "the product of two u64 deltas fits u128 and the sample span is nonzero"
)]
fn along(at: u64, a: Sample, b: Sample) -> Option<u64> {
	let span = std::num::NonZeroU128::new(u128::from(b.at.checked_sub(a.at)?))?;
	let ticks = u128::from(b.ticks.checked_sub(a.ticks)?);
	let delta = u128::from(at.abs_diff(a.at)) * ticks;
	if at >= a.at {
		a.ticks.checked_add((delta / span).try_into().ok()?)
	} else {
		Some(
			a.ticks
				.saturating_sub(delta.div_ceil(span.get()).try_into().unwrap_or(u64::MAX)),
		)
	}
}

/// The PCR ticks from `from` forward to `to`, through the wrap: a step back reads as most of the
/// period.
#[expect(
	clippy::arithmetic_side_effects,
	reason = "both operands are reduced modulo the 42-bit PCR period"
)]
pub fn step(from: u64, to: u64) -> u64 {
	(to % PCR_WRAP + PCR_WRAP - from % PCR_WRAP) % PCR_WRAP
}

/// A PCR step that belongs to another clock instead of extending this one: any a
/// `discontinuity_indicator` declares, and any back or too far forward to be elapsed time. A
/// step back wraps to more than half the period, far past the leap threshold.
pub fn splice(step: u64, flagged: bool) -> bool {
	flagged || step > LEAP_TICKS
}

/// The step between two readings of a clock that wraps: forward by up to half the range,
/// otherwise back, so a wrap reads as the small forward step it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Delta {
	/// Ahead by this many ticks.
	Forward(u64),
	/// Behind by this many ticks.
	Back(u64),
}

impl Delta {
	/// From `last` to `value`, both below `wrap`.
	#[expect(
		clippy::arithmetic_side_effects,
		reason = "both supported clock periods fit 42 bits and are nonzero"
	)]
	pub fn between(last: u64, value: u64, wrap: u64) -> Self {
		let step = (value % wrap + wrap - last % wrap) % wrap;
		if step <= wrap / 2 {
			Self::Forward(step)
		} else {
			Self::Back(wrap - step)
		}
	}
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

/// What one PCR says of the clock since the last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
	/// The first PCR, or the first since a break, which measures nothing.
	Start,
	/// The same value again, which is no progress.
	Frozen,
	/// Ahead by this many ticks.
	Forward(u64),
	Back,
}

/// The last two PCRs on one timeline, unwrapped from its first.
#[derive(Clone, Copy, Debug, Default)]
struct Timebase {
	generation: u64,
	before: Option<Sample>,
	last: Option<Sample>,
}

impl Timebase {
	fn push(&mut self, sample: Sample) {
		self.before = self.last.replace(sample);
	}

	/// The clock at input offset `at`, past the last PCR, at the rate of the interval before it.
	fn extrapolate(&self, at: u64) -> Option<u64> {
		along(at, self.before?, self.last?)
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
#[derive(Clone, Default)]
pub struct ProgramClock {
	last: Option<Pcr>,
	/// Whether the clock broke since `last`, so that the step to the next measures nothing.
	broken: bool,
	/// The reading at `last`, and the least it reads from then on: what a program brought from the
	/// clock it left, which covers part of the interval still open.
	elapsed: u64,
	floor: u64,
	/// [`Pcr::count`] when the value last changed: one sent again is no progress, and leaves the
	/// interval open.
	since: u64,
	/// Ticks and packets over every valid interval since the last break.
	pace: (u64, u64),
	timebase: Timebase,
	/// The timebase before, for what began in it.
	ended: Option<Timebase>,
	meter: Meter,
}

#[expect(
	clippy::arithmetic_side_effects,
	reason = "PCR steps fit 42 bits, packet counts only grow, and products are widened to u128"
)]
impl ProgramClock {
	/// The clock on `pid`, reading `elapsed` before its first PCR, on a multiplex already measured
	/// at `rate`. Its generations are its own among the clocks of other PIDs.
	pub(crate) fn new(pid: Pid, elapsed: u64, rate: Option<u64>) -> Self {
		Self {
			elapsed,
			meter: Meter::measured(rate),
			timebase: Timebase {
				generation: u64::from(pid.as_u16()) << 48,
				..Default::default()
			},
			..Default::default()
		}
	}

	/// This clock moved to `pid`, whose first PCR reads as one after a break.
	pub(crate) fn moved(&self, pid: Pid) -> Self {
		let mut to = Self {
			timebase: Self::new(pid, 0, None).timebase,
			ended: None,
			..self.clone()
		};
		to.discontinuity();
		to
	}

	/// A program that read `from` until packet `count` now reads this clock, which never runs back.
	pub(crate) fn catch_up(&mut self, from: &Self, count: u64) {
		let elapsed = from.at(count);
		if elapsed.saturating_sub(self.elapsed) > MAX_INTERVAL {
			// It stood still meanwhile: go on as the other did, or its own pace would charge every
			// packet since again.
			(self.elapsed, self.since, self.pace) = (from.elapsed, from.since, from.pace);
		}
		self.floor = self.floor.max(elapsed);
	}

	/// The next PCR. Call [`discontinuity`](Self::discontinuity) first if its packet flags one.
	pub fn pcr(&mut self, pcr: Pcr) {
		self.step(pcr);
	}

	/// [`pcr`](Self::pcr), saying how it stepped.
	pub(crate) fn step(&mut self, pcr: Pcr) -> Step {
		let last = self.last.replace(pcr);
		let broken = std::mem::take(&mut self.broken);
		let forward = last.map_or(0, |last| step(last.raw, pcr.raw));
		let kind = match last.filter(|_| !broken) {
			None => Step::Start,
			Some(_) if forward == 0 => Step::Frozen,
			Some(last) => match Delta::between(last.raw, pcr.raw, PCR_WRAP) {
				Delta::Forward(step) => Step::Forward(step),
				Delta::Back(_) => Step::Back,
			},
		};

		// Nothing measures time or a rate on a clock that stands still.
		if kind != Step::Frozen {
			let packets = match last {
				Some(_) => pcr.count.saturating_sub(self.since),
				None => 0,
			};
			let spanned = self.paced(packets);
			let ticks = match kind {
				// What an open interval was charged stays charged, or a small step after a long
				// silence would freeze the clock for as long as it lasted.
				Step::Forward(step) if step <= MAX_INTERVAL => {
					self.pace.0 += step;
					self.pace.1 += packets;
					step.max(spanned.saturating_sub(MAX_INTERVAL))
				}
				_ => spanned,
			};
			self.elapsed = self.elapsed.saturating_add(ticks).max(self.floor);
			self.since = pcr.count;
			if broken {
				self.pace = (0, 0);
			}
			self.meter.pcr(pcr.raw, pcr.count);
		}

		let raw = pcr.raw % PCR_WRAP;
		if self.timebase.last.is_some() && splice(forward, false) {
			self.end();
		}
		let ticks = (self.timebase.last).map_or(raw, |last| last.ticks.saturating_add(forward));
		self.timebase.push(Sample { at: pcr.at, ticks });
		kind
	}

	/// The clock's PID flagged a `discontinuity_indicator`: the next PCR starts another timebase.
	pub fn discontinuity(&mut self) {
		self.broken = true;
		self.meter.discontinuity();
		self.end();
	}

	/// End the timebase: what comes later is not placed after what was extrapolated on it.
	pub(crate) fn end(&mut self) {
		let next = Timebase {
			generation: self.timebase.generation.wrapping_add(1),
			..Default::default()
		};
		// One that never had a PCR placed nothing, so the one before it is still the last.
		let ended = std::mem::replace(&mut self.timebase, next);
		if ended.last.is_some() {
			self.ended = Some(ended);
		}
	}

	/// Ticks `packets` span at the pace measured, or none until that covers 1 s: a loss empties one
	/// interval, and its pace alone would read the next as many times its length.
	fn paced(&self, packets: u64) -> u64 {
		let (ticks, total) = self.pace;
		match total {
			0 => 0,
			_ if ticks < MAX_INTERVAL => 0,
			_ => u64::try_from(u128::from(packets) * u128::from(ticks) / u128::from(total)).unwrap_or(u64::MAX),
		}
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
		self.elapsed.max(self.floor)
	}

	/// [`elapsed`](Self::elapsed) at input packet `count`, which runs on past the last PCR once the
	/// interval since outlasts any valid one (1 s) at the pace measured. A PCR may close a
	/// shorter one yet, and a burst must not run the clock ahead of it.
	pub fn at(&self, count: u64) -> u64 {
		let open = match self.last {
			Some(_) => self.paced(count.saturating_sub(self.since)),
			None => 0,
		};
		(self.elapsed.saturating_add(open.saturating_sub(MAX_INTERVAL))).max(self.floor)
	}

	/// The constant rate of the multiplex, in bits per second, if it has one: see
	/// [`mux_rate`](crate::mux_rate).
	pub fn rate(&self) -> Option<u64> {
		self.meter.published()
	}

	/// Which timebase is running. No two of one [`Demux`](crate::demux::Demux)'s clocks share a
	/// value.
	pub fn generation(&self) -> u64 {
		self.timebase.generation
	}

	/// A PES or section whose first byte sits at input offset `at`, after the last PCR;
	/// `None` before the timebase's first.
	pub fn span(&self, at: u64) -> Option<Span> {
		Some(Span {
			at,
			before: self.timebase.last?,
			generation: self.timebase.generation,
			ticks: None,
		})
	}
}

/// Where a PES or section starts in the input, and the program clock there once known.
#[derive(Clone, Copy)]
pub struct Span {
	/// The input offset of its first byte.
	at: u64,
	/// The last PCR before it.
	before: Sample,
	/// The [`ProgramClock::generation`] it started in.
	generation: u64,
	/// The program clock at its first byte, in its timebase's unwrapped 27 MHz ticks.
	ticks: Option<u64>,
}

impl Span {
	/// The [`ProgramClock::generation`] it started in.
	pub fn generation(&self) -> u64 {
		self.generation
	}

	/// The program clock at its first byte, in its timebase's unwrapped 27 MHz ticks, once
	/// [placed](Self::place) or [settled](Self::settle).
	pub fn ticks(&self) -> Option<u64> {
		self.ticks
	}

	/// Place it if `clock`, the one it started on, now can: between the PCRs either side of it, or
	/// where its timebase ended before another PCR, past the last two. Call it at every PCR and
	/// break of the clock.
	pub fn place(&mut self, clock: &ProgramClock) {
		if self.ticks.is_some() {
			return;
		}
		if self.generation == clock.timebase.generation {
			self.ticks = self.between(&clock.timebase);
		} else {
			self.settle(clock);
		}
	}

	/// [`place`](Self::place) it with no PCR to come, as when the input ends or the program takes
	/// its clock from another PID: extrapolate from the last two.
	pub fn settle(&mut self, clock: &ProgramClock) {
		let timebase = [Some(&clock.timebase), clock.ended.as_ref()]
			.into_iter()
			.flatten()
			.find(|timebase| timebase.generation == self.generation);
		if self.ticks.is_none()
			&& let Some(timebase) = timebase
		{
			self.ticks = self.between(timebase).or_else(|| timebase.extrapolate(self.at));
		}
	}

	/// Interpolated up to the last PCR, if that came after it started.
	fn between(&self, timebase: &Timebase) -> Option<u64> {
		let after = timebase.last.filter(|last| last.at > self.before.at)?;
		along(self.at, self.before, after)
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
	/// Per PID: access units delivered, and the clock at the last one, or at registration.
	/// Kept per PID rather than per route, so a PMT remap carries it like `retired_stats`.
	streams: HashMap<Pid, (u64, Option<u64>)>,
	/// PIDs the PMT stopped listing: their counts stay, but they are not quiet.
	retired: HashSet<Pid>,
}

impl Liveness {
	/// The PMT declared `pid`. Its silence counts from here until it delivers.
	pub fn register(&mut self, pid: Pid, now: Option<u64>) {
		let entry = self.streams.entry(pid).or_insert((0, now));
		if self.retired.remove(&pid) {
			entry.1 = now;
		}
	}

	/// The route on `pid` ended. Until a PMT declares it again it is not silent, only gone.
	pub fn retire(&mut self, pid: Pid) {
		if self.streams.contains_key(&pid) {
			self.retired.insert(pid);
		}
	}

	/// `pid` delivered `units` access units just now.
	pub fn delivered(&mut self, pid: Pid, units: u64, now: Option<u64>) {
		if units == 0 {
			return;
		}
		if let Some((count, last)) = self.streams.get_mut(&pid) {
			*count = count.saturating_add(units);
			*last = now;
		}
	}

	/// `pid`'s access units and how long it has been quiet, or `None` for one gone or without a
	/// clock to time it since.
	pub fn stream(&self, pid: Pid, now: Option<u64>) -> (u64, Option<Duration>) {
		let Some(&(units, last)) = self.streams.get(&pid) else {
			return (0, None);
		};
		let quiet = now
			.zip(last)
			.filter(|_| !self.retired.contains(&pid))
			.map(|(now, last)| {
				let nanos = u128::from(now.saturating_sub(last)).saturating_mul(1_000) / 27;
				Duration::from_nanos(nanos.try_into().unwrap_or(u64::MAX))
			});
		(units, quiet)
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
#[derive(Default)]
pub struct PtsUnwrap {
	last: Option<u64>,
	offset: i64,
}

#[expect(
	clippy::arithmetic_side_effects,
	reason = "33-bit PTS differences fit i64 and converting i64 eras to PCR fits i128"
)]
impl PtsUnwrap {
	/// The wrap offset `raw` falls in, nearest the last.
	fn era(&self, raw: u64) -> i64 {
		const WRAP: i64 = 1 << 33;
		let Some(last) = self.last else {
			return self.offset;
		};
		match (raw & ((1 << 33) - 1)) as i64 - last as i64 {
			diff if diff < -WRAP / 2 => self.offset.saturating_add(WRAP),
			diff if diff > WRAP / 2 => self.offset.saturating_sub(WRAP),
			_ => self.offset,
		}
	}

	/// Unwrap `raw` and make it the history the next reading follows.
	pub fn unwrap(&mut self, raw: u64) -> i64 {
		let raw = raw & ((1 << 33) - 1);
		self.offset = self.era(raw);
		self.last = Some(raw);
		self.offset.saturating_add(raw as i64)
	}

	/// Unwrap the PTS `raw`, or `None`, leaving the history as it was, for one that reads before
	/// the broadcast clock's zero: a straggler behind a wrap the first PTS already crossed.
	pub fn pts(&mut self, raw: u64) -> Option<u64> {
		let raw = raw & ((1 << 33) - 1);
		let ticks = u64::try_from(self.era(raw).checked_add(raw as i64)?).ok()?;
		self.unwrap(raw);
		Some(ticks)
	}

	/// `raw`, a 27 MHz PCR, in the wrap nearest the last PTS, or in the current one before any:
	/// signed, since a PCR just behind a wrap the PTS already crossed lands in the one before.
	pub fn pcr(&self, raw: u64) -> i128 {
		let period = i128::from(PCR_WRAP);
		let reference = (i128::from(self.offset) + i128::from(self.last.unwrap_or(raw / 300))) * 300;
		let raw = i128::from(raw);
		raw + (reference - raw + period / 2).div_euclid(period) * period
	}
}

#[cfg(test)]
mod test;
