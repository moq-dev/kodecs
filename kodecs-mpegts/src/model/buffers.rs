//! The receiver's transport buffers and Bsys behind the slot lattice, as packets are offered at each
//! position and the rate changes between slots. The buffers here are counted in bits as they drain,
//! which says whether each packet that the core admits had room.

use klaw::{Disabled, History, ReplayCx};

use crate::engine::{self, Entry, Lattice, Line, Phase, Rx, System};
use crate::schedule::PACKET;

const SECOND: i128 = 1_000_000_000;
const PACKET_BITS: i128 = 188 * 8;
/// The media's transport buffer passes on a packet in 12.5 ms, which is two positions of a slot.
const MEDIA: Rx = Rx {
	rate: 120_320,
	leak: None,
	transport: 512,
};
const TABLES: Rx = Rx {
	rate: 1_000_000,
	leak: None,
	transport: 512,
};
/// Two slots of four packets and part of a third. The clock takes the first position of each.
const DEPTH: usize = 10;
/// Positions that tables are offered at in a burst, which Bsys has no room for.
const BURST: usize = 15;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	/// The next slot, at this many packets a slot, with its clock packet on the media's PID.
	Slot(u64),
	Media,
	Tables,
	/// Tables at each position of the slot.
	Burst,
	Null,
}

/// A buffer that drains at a rate in bits a second. Its level is in bits times nanoseconds.
struct Leaky {
	level: i128,
	at: i128,
	/// Since when it has not been empty.
	busy: i128,
}

impl Leaky {
	fn new() -> Self {
		Self {
			level: 0,
			at: i128::MIN / 2,
			busy: 0,
		}
	}

	fn drain(&mut self, rate: i128, to: i128) {
		let to = to.max(self.at);
		// A rate below 1 Gb/s times the time since the first slot is far from the limit.
		self.level = (self.level - rate * (to - self.at).min(100 * SECOND)).max(0);
		self.at = to;
	}

	fn add(&mut self, rate: i128, at: i128) {
		self.drain(rate, at);
		if self.level == 0 {
			self.busy = at;
		}
		self.level += PACKET_BITS * SECOND;
	}

	fn over(&self, bytes: i128) -> bool {
		self.level > bytes * 8 * SECOND
	}
}

struct Run {
	/// How many packets a slot has, and the positions left in it.
	rate: u64,
	left: usize,
	/// Consecutive packets of tables, and those that had to wait.
	most: i128,
	waited: usize,
	skipped: usize,
	changes: usize,
}

struct Receiver;

/// The slot being laid.
struct Laid {
	lattice: Lattice,
	position: usize,
}

impl History for Receiver {
	type Event = Event;
	type Observation = Run;

	fn events(&self, history: &[Event], run: &Run, out: &mut Vec<Event>) {
		if run.left > 0 {
			out.extend(match run.rate {
				4 => vec![Event::Media, Event::Tables, Event::Null],
				_ => vec![Event::Burst],
			});
		} else if history.len() < DEPTH {
			out.extend([Event::Slot(4), Event::Slot(BURST as u64 + 1)]);
		}
	}

	fn replay(&self, history: &[Event], cx: &mut ReplayCx) -> Result<Run, Disabled> {
		let mut run = Run {
			rate: 0,
			left: 0,
			most: 0,
			waited: 0,
			skipped: 0,
			changes: 0,
		};
		let mut phase: Option<Phase> = None;
		let mut index = 40;
		let mut slot: Option<Laid> = None;
		let (mut media, mut tables): (Option<Line>, Option<Line>) = (None, None);
		let mut system = System::new();
		// The same buffers, as the receiver has them.
		let (mut tb, mut tbsys, mut bsys) = (Leaky::new(), Leaky::new(), Leaky::new());
		let clock = engine::passes(MEDIA) as i128;
		let offers = history.iter().flat_map(|&event| match event {
			Event::Burst => vec![Event::Tables; BURST],
			event => vec![event],
		});
		for event in offers {
			if let Event::Slot(packets) = event {
				if run.left > 0 {
					return Err(Disabled);
				}
				let rate = packets * PACKET;
				let next = match phase {
					None => engine::starts(rate, 0),
					Some(phase) if phase.rate == rate => phase,
					Some(phase) => {
						run.changes += 1;
						engine::takes_over(phase, rate, index)
					}
				};
				phase = Some(next);
				let lattice = Lattice::new(next, index);
				cx.require(lattice.count() as u64 == packets, "SlotCount");
				let start = lattice.time(0);
				if let Some(Laid { lattice, .. }) = slot {
					// No byte moves as the rate changes, but for rounding.
					cx.require((lattice.time(lattice.count()) - start).abs() <= 1, "SlotGap");
				}
				index += 1;
				(run.rate, run.left) = (packets, lattice.count() - 1);
				system.open(rate, start);
				let (line, _) = engine::opening(&lattice, media, clock);
				media = Some(line);
				tb.add(MEDIA.rate.into(), start);
				cx.require(!tb.over(512), "ClockOverflow");
				slot = Some(Laid { lattice, position: 1 });
				continue;
			}
			let Laid { lattice, position } = slot.as_mut().ok_or(Disabled)?;
			if run.left == 0 {
				return Err(Disabled);
			}
			let at = *position;
			(*position, run.left) = (at + 1, run.left - 1);
			let now = lattice.time(at);
			let entry = match event {
				Event::Media => engine::enter(lattice, at, Some(MEDIA), media, None, 184, Some(clock), false, system),
				Event::Tables => engine::enter(lattice, at, Some(TABLES), tables, None, 184, None, true, system),
				Event::Null | Event::Burst | Event::Slot(_) => continue,
			};
			let entered = match entry {
				Entry::Wait(ready) => {
					cx.require(ready > now, "WaitWithoutEnd");
					cx.require(lattice.position(ready, at) > at, "PositionWithoutEnd");
					run.waited += 1;
					continue;
				}
				Entry::Skip => {
					run.skipped += 1;
					continue;
				}
				Entry::Enter(entered) => entered,
			};
			cx.require(entered.line.empty >= lattice.time(at + 1), "PassedTooSoon");
			if event == Event::Media {
				media = Some(entered.line);
				tb.add(MEDIA.rate.into(), now);
				cx.require(!tb.over(512), "TransportOverflow");
				cx.require(entered.line.empty - tb.busy <= SECOND, "NeverEmpty");
				continue;
			}
			tables = Some(entered.line);
			system = entered.system;
			// It enters Bsys once those before it have left TBsys, and is all there as it is empty.
			tbsys.drain(TABLES.rate.into(), now);
			let begins = now + tbsys.level / i128::from(TABLES.rate);
			tbsys.add(TABLES.rate.into(), now);
			cx.require(!tbsys.over(512), "TransportOverflow");
			let rsys = i128::from((run.rate * PACKET / 500).max(80_000));
			bsys.add(rsys, begins);
			bsys.drain(rsys, entered.line.empty);
			run.most = run.most.max(bsys.level / (8 * SECOND));
			cx.require(!bsys.over(1_536), "SystemOverflow");
		}
		Ok(run)
	}
}

#[test]
fn receiver_buffers() {
	let coverage = klaw::history(Receiver)
		.up_to(DEPTH)
		.cover("waits", |_, run| run.waited > 0)
		.cover("leaves room for the clock", |_, run| run.skipped > 0)
		.cover("fills Bsys", |_, run| run.most > 1_400)
		.cover("changes its rate", |_, run| run.changes > 0)
		.check()
		.unwrap();
	assert!(coverage.stats.distinct > 5_000, "{:?}", coverage.stats);
}
