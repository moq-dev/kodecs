//! A program clock across the 42-bit wrap, breaks that are flagged and ones that aren't, repeated
//! values, and gaps. The multiplex sends one packet a millisecond, so the packets say how much time
//! really passed.

use std::time::Instant;

use klaw::{Disabled, History, ReplayCx};

use crate::Pid;
use crate::clock::{PCR_HZ, PCR_OFFSET, Pcr, ProgramClock, Span};
use crate::mux_rate::{PCR_WRAP, Verdict};

const MS: u64 = PCR_HZ / 1_000;
/// The clock wraps in its second interval.
const START: u64 = PCR_WRAP - 60 * MS;
const DEPTH: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	/// The PCR and the packets advance by this many milliseconds.
	Run(u64),
	/// The value of the last PCR again, 40 ms on.
	Repeat,
	/// 40 ms on, the PCR is this many seconds ahead of the time that passed.
	Jump(i64),
	/// The same, by 3 s, with the break flagged.
	Break,
	/// A PES starts, 10 ms after the last PCR.
	Pes,
}

struct Run {
	clock: ProgramClock,
	wrapped: bool,
	/// Broken intervals timed by their packets.
	paced: usize,
	/// PESs placed between two PCRs, and ones placed after their timebase ended.
	between: usize,
	settled: usize,
}

struct Program;

/// A PES still to be placed.
struct Pending {
	span: Span,
	at: u64,
	/// The clock there, if the PCRs around it are on one timeline.
	ticks: u64,
}

fn read(clock: &mut ProgramClock, raw: u64, packets: u64, arrival: Instant) {
	clock.pcr(Pcr::new(raw % PCR_WRAP, packets * 188, packets, arrival));
}

impl History for Program {
	type Event = Event;
	type Observation = Run;

	fn events(&self, _: &[Event], _: &Run, out: &mut Vec<Event>) {
		use Event::*;
		out.extend([Run(40), Run(1_000), Run(1_500), Repeat, Jump(20), Jump(-5), Break, Pes]);
	}

	fn replay(&self, history: &[Event], cx: &mut ReplayCx) -> Result<Run, Disabled> {
		let arrival = Instant::now();
		// Packet `n` goes out at `n` ms, and the PCR's timeline is unwrapped here.
		let (mut packets, mut ticks) = (1, START);
		let mut run = Run {
			clock: ProgramClock::new(Pid(0x100), 0, Verdict::Unmeasured),
			wrapped: false,
			paced: 0,
			between: 0,
			settled: 0,
		};
		read(&mut run.clock, ticks, packets, arrival);
		// The packets of the last PCR whose value was new, and the time measured since a break, with
		// the packets in it.
		let (mut since, mut measured, mut counted) = (packets, 0, 0);
		let mut pending: Vec<Pending> = Vec::new();
		for &event in history {
			let (elapsed, generation) = (run.clock.elapsed(), run.clock.generation());
			let (step, passed) = match event {
				Event::Pes => {
					let at = packets * 188 + PCR_OFFSET + 1_880;
					if pending.iter().any(|pes| pes.at == at) {
						return Err(Disabled);
					}
					let span = run.clock.span(at).ok_or(Disabled)?;
					cx.require(span.generation() == generation, "SpanTimebase");
					let ticks = ticks + 10 * MS;
					pending.push(Pending { span, at, ticks });
					continue;
				}
				Event::Run(ms) => (Some(ms * MS), ms),
				Event::Repeat => (Some(0), 40),
				Event::Jump(seconds) => (Some((40 * MS).wrapping_add_signed(seconds * PCR_HZ as i64)), 40),
				Event::Break => (None, 40),
			};
			packets += passed;
			let forward = step.unwrap_or(40 * MS + 3 * PCR_HZ);
			ticks = ticks.wrapping_add(forward);
			run.wrapped |= ticks >= PCR_WRAP;
			if step.is_none() {
				run.clock.discontinuity();
			}
			read(&mut run.clock, ticks, packets, arrival);

			let added = run.clock.elapsed().checked_sub(elapsed);
			cx.require(added.is_some(), "RanBack");
			let waited = packets - since;
			let expected = match step {
				Some(0) => 0,
				// An interval that measures time adds just that.
				Some(by) if by <= PCR_HZ => {
					measured += by;
					counted += waited;
					by
				}
				// One that doesn't takes its packets' time, once they have a pace.
				_ if measured >= PCR_HZ => {
					run.paced += 1;
					waited * measured / counted
				}
				_ => 0,
			};
			if step.is_none() {
				(measured, counted) = (0, 0);
			}
			if step != Some(0) {
				since = packets;
			}
			cx.require(added == Some(expected), "Elapsed");
			cx.require(run.clock.at(packets) >= run.clock.elapsed(), "AtBeforeElapsed");

			let continues = step.is_some_and(|by| by <= 10 * PCR_HZ);
			cx.require((run.clock.generation() == generation) == continues, "Timebase");
			for mut pes in pending.drain(..) {
				pes.span.place(&run.clock);
				match (pes.span.ticks(), continues) {
					(Some(placed), true) => {
						run.between += 1;
						let before = pes.ticks - 10 * MS;
						// Its timebase counts from the raw value of its first PCR.
						let offset = |ticks: u64| ticks % PCR_WRAP;
						let ahead = (offset(placed) + PCR_WRAP - offset(before)) % PCR_WRAP;
						cx.require(ahead <= forward, "PlacedOutside");
						cx.require(forward != passed * MS || ahead == 10 * MS, "Misplaced");
					}
					(None, true) => cx.require(false, "Unplaced"),
					(Some(_), false) => run.settled += 1,
					// A timebase with one PCR has no rate.
					(None, false) => {}
				}
			}
		}
		Ok(run)
	}
}

#[test]
fn recovery() {
	let coverage = klaw::history(Program)
		.up_to(DEPTH)
		.cover("wrapped", |_, run| run.wrapped)
		.cover("timed by packets", |_, run| run.paced > 0)
		.cover("placed", |_, run| run.between > 1)
		.cover("settled after a break", |_, run| run.settled > 0)
		.check()
		.unwrap();
	assert!(coverage.stats.distinct > 50_000, "{:?}", coverage.stats);
}
