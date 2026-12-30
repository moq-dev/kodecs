//! A padded [`Schedule`] as units come on two PIDs and slots are laid between them. Every slot has
//! to be whole, in order, and on the lattice, and every unit has to go out by its deadline, whole.

use std::time::Duration;

use klaw::{Disabled, History, ReplayCx};

use crate::Pid;
use crate::packet::PACKET_SIZE;
use crate::schedule::{Buffer, PACKET, Schedule, Timing, Unit};
use crate::write::{NULL_PACKET, PCR_INTERVAL, adaptation_packet};

const MS: fn(u64) -> Duration = Duration::from_millis;
const WINDOW: Duration = Duration::from_millis(100);
/// Packets a slot.
const RATE: u64 = 6;
const CLOCK: Pid = Pid(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	/// A unit of this many packets on a PID, due so many ms after the last on any.
	Push(u8, usize, u64),
	/// The next slot, if no unit still to come could go out in it.
	Lay,
}

struct Run {
	slots: usize,
	/// Units that went out over more than one slot.
	split: usize,
	units: usize,
	refused: usize,
}

struct Export;

/// A unit that has not gone out whole.
struct Queued {
	unit: u8,
	count: usize,
	sent: usize,
	/// The slot of its first packet.
	first: u128,
	by: Duration,
}

/// A unit of `count` packets, whose payload says which it is.
fn packets(pid: Pid, unit: u8, count: usize) -> Vec<u8> {
	let mut out = Vec::new();
	for at in 0..count {
		let mut packet = [unit; PACKET_SIZE];
		packet[..5].copy_from_slice(&[0x47, 0x40 >> (6 * at.min(1)), pid.as_u16() as u8, 0x10, at as u8]);
		packet[1] = if at == 0 { 0x40 } else { 0 };
		out.extend(packet);
	}
	out
}

impl History for Export {
	type Event = Event;
	type Observation = Run;

	fn events(&self, _: &[Event], _: &Run, out: &mut Vec<Event>) {
		out.push(Event::Lay);
		for (count, after) in [(1, 0), (1, 40), (12, 0), (12, 40)] {
			out.extend([Event::Push(1, count, after), Event::Push(2, count, after)]);
		}
	}

	fn replay(&self, history: &[Event], cx: &mut ReplayCx) -> Result<Run, Disabled> {
		let mut schedule: Schedule<u8> = Schedule::new(WINDOW);
		schedule.set_rate(Some(RATE * PACKET)).unwrap();
		schedule.set_clock(CLOCK);
		for pid in [1, 2] {
			let buffer = Buffer::new(2_000_000).with_decoder(4_096, WINDOW);
			schedule.set_buffer(Pid(pid), buffer).unwrap();
		}
		let mut run = Run {
			slots: 0,
			split: 0,
			units: 0,
			refused: 0,
		};
		let mut due = schedule.origin();
		let mut queued: [Vec<Queued>; 2] = Default::default();
		let mut last: Option<u128> = None;
		let mut wire = 0;
		let mut pushed = 0;
		let mut ended = false;
		let mut events = history.iter().copied().peekable();
		loop {
			let known = match events.next() {
				Some(Event::Push(pid, count, after)) => {
					due += MS(after);
					let unit = packets(Pid(pid.into()), pushed, count);
					let timing = Timing { by: due, decode: due };
					schedule.complete(pushed);
					match schedule.push(Unit::new(Pid(pid.into()), timing, unit)) {
						Ok(()) => queued[usize::from(pid) - 1].push(Queued {
							unit: pushed,
							count,
							sent: 0,
							first: 0,
							by: due,
						}),
						// More than the PID's buffer passes on by then.
						Err(_) => run.refused += 1,
					}
					pushed += 1;
					continue;
				}
				Some(Event::Lay) => Some(crate::schedule::slot(due).saturating_sub(4)),
				// All that is queued goes out at the end.
				None if !ended => {
					ended = true;
					continue;
				}
				None => None,
			};
			let slot = match schedule.advance(known, false) {
				Ok(slot) => slot,
				// The units need more than the multiplex has.
				Err(_) if known.is_none() || !queued.iter().all(Vec::is_empty) => {
					run.refused += 1;
					return Ok(run);
				}
				Err(_) => {
					cx.require(false, "FailedEmpty");
					return Err(Disabled);
				}
			};
			let Some(mut slot) = slot else {
				match known {
					Some(_) => return Err(Disabled),
					None => break,
				}
			};
			cx.require(last.is_none_or(|last| slot.index > last), "SlotOrder");
			let skipped = last.map_or(0, |last| slot.index - last - 1);
			last = Some(slot.index);
			run.slots += 1;
			let (bytes, mut done) = slot.layout(&adaptation_packet(CLOCK, Some(slot.pcr)), &NULL_PACKET);
			let laid = bytes.as_chunks::<PACKET_SIZE>().0;
			wire += laid.len();
			cx.require(laid.len() as u64 == RATE, "SlotCount");
			cx.require(skipped == 0 || slot.discontinuity, "UnflaggedGap");
			cx.require(
				crate::packet::pcr(&laid[0]) == Some(slot.pcr) || slot.clocked,
				"ClockFirst",
			);
			for (at, packet) in laid.iter().enumerate() {
				let pid = Pid::of(packet);
				let body = crate::packet::payload(packet);
				let crate::packet::Payload::Bytes(body) = body else {
					continue;
				};
				if pid == Pid::NULL {
					continue;
				}
				let lane = &mut queued[usize::from(pid.as_u16()) - 1];
				let Some(Queued {
					unit,
					count,
					sent,
					first,
					by,
				}) = lane.first_mut()
				else {
					cx.require(false, "Invented");
					break;
				};
				cx.require(body.last() == Some(unit), "UnitOrder");
				if *sent == 0 {
					*first = slot.index;
				}
				*sent += 1;
				// A packet that takes the PCR moves its payload on, maybe into one more packet.
				if done
					.front()
					.is_some_and(|(through, units)| *through == at + 1 && units.contains(unit))
				{
					cx.require(*sent == *count || *sent == *count + 1, "Partial");
					// The slot's bytes go out up to its boundary, at an even pace.
					let slot_ns = PCR_INTERVAL.as_nanos();
					let end = (slot.index - 1) * slot_ns + (at as u128 + 1) * slot_ns / u128::from(RATE);
					cx.require(end <= by.as_nanos(), "Late");
					run.split += usize::from(*first < slot.index);
					run.units += 1;
					done.pop_front();
					lane.remove(0);
				}
			}
			cx.require(done.is_empty(), "Completion");
		}
		cx.require(queued.iter().all(Vec::is_empty), "Unsent");
		cx.require(wire as u64 == RATE * run.slots as u64, "WireCount");
		Ok(run)
	}
}

#[test]
fn slots() {
	let coverage = klaw::history(Export)
		.up_to(4)
		.cover("a unit over two slots", |_, run| run.split > 0)
		.cover("three units", |_, run| run.units == 3)
		.cover("too much", |_, run| run.refused > 0)
		.check()
		.unwrap();
	assert!(coverage.stats.distinct > 1_000, "{:?}", coverage.stats);
}
