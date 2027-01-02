//! `mpegts_schedule`: `flags window rate video` and then operations, one opcode byte and its
//! operands each. Flag bit 0 pads to a rate, bit 1 opens the timeline for a reader without a
//! clock, bit 2 puts the clock on the video PID, bit 3 repeats SI and bit 4 runs the clock
//! continuously.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use super::usage::{Cap, measure, worked};
use super::{Input, Rng, build};
use crate::Pid;
use crate::health::Multiplex;
use crate::mux_rate::PCR_WRAP;
use crate::packet::{PACKET_SIZE, Payload, SectionReassembler, VersionNumber, payload, pcr};
use crate::psi::{Association, Es, Pat, Pmt, encode_pat, encode_pmt};
use crate::schedule::{Buffer, Error, Frame, PACKET, Psi, Schedule, Si, SiKey, Slot, Tables, Timing, Unit, slot};
use crate::write::{NULL_PACKET, PCR_INTERVAL, PesUnit, adaptation_packet, number, pes_packets, section_packets};

const PADDED: u8 = 1;
const OPENING: u8 = 2;
const ON_VIDEO: u8 = 4;
const SI: u8 = 8;
const CONTINUOUS: u8 = 16;

/// More operations than this only repeat themselves, each worth a second of slots.
const OPS: usize = 200;
const CLOCK: Pid = Pid(0x1ff);
/// Placed sections, and a stream only some tables list.
const PLACED: Pid = build::CUES;
const ADDED: Pid = Pid(0x103);
/// The SI tables repeated, two of them on one PID.
const SDT: SiKey = (Pid(0x11), 0x42);
const EIT: SiKey = (Pid(0x12), 0x4e);
const EIT_SCHEDULE: SiKey = (Pid(0x12), 0x50);

/// The longest a receiver holds data (H.222.0 (08/2023) 2.4.2.7): in general, and of the AVC the
/// tables may list.
const HOLD: Duration = Duration::from_secs(1);
const HOLD_AVC: Duration = Duration::from_secs(10);
/// The slots an operation adds at most: its backfill, the longest window and [`HOLD_AVC`].
const SLOTS: u64 = 500;
/// The steps laying one slot may take, fixed and for each byte queued, as every queued unit may be
/// looked at.
const STEPS: (usize, usize) = (1 << 12, 8);
/// An output is as long as its rate and span make it, so only its queue is held to the input: three
/// bytes ask for up to 34 KB, held here and in the schedule.
const CAP: Cap = Cap {
	peak: (1 << 21, 1 << 15),
	allocated: (usize::MAX, 0),
	work: (usize::MAX, 0),
};

/// What went into a schedule and has come out of it.
struct Model {
	schedule: Schedule<u32>,
	flags: u8,
	/// The media time the operations have reached, on the schedule's timeline.
	now: Duration,
	/// The payload queued on each media PID, and how much of it has gone out.
	queued: BTreeMap<Pid, (Vec<u8>, usize)>,
	/// The items attached and not yet returned: their PID and how much of its payload is out by
	/// then.
	attached: HashMap<u32, (Pid, usize)>,
	items: u32,
	window: Duration,
	/// Each placed unit that may still have to begin: where its payload does, and by when it must.
	placed: VecDeque<(usize, Duration)>,
	/// The program tables as last stated.
	psi: Arc<Psi>,
	/// Every table section stated so far, and which statement it was.
	stated: HashMap<Vec<u8>, u32>,
	/// The latest statement of each table to go out, by PID and table ID.
	latest: HashMap<(Pid, u8), u32>,
	/// The section open on each table PID.
	sections: BTreeMap<Pid, (SectionReassembler, bool)>,
	multiplex: Multiplex,
	counters: HashMap<Pid, u8>,
	last: Option<(u128, u64)>,
	version: u32,
	slots: u64,
	budget: u64,
}

impl Model {
	fn new(flags: u8, window: u8, rate: u8, video: u8) -> Self {
		let mut schedule = Schedule::new(Duration::from_millis(u64::from(window) * 8));
		if flags & PADDED != 0 {
			schedule
				.set_rate(Some(Self::rate(rate)))
				.expect("a rate with room for media");
		}
		schedule.set_clock(match flags & ON_VIDEO {
			0 => CLOCK,
			_ => build::VIDEO,
		});
		for (pid, buffer) in [
			(CLOCK, 7),
			(build::VIDEO, video),
			(build::AUDIO, 5),
			(PLACED, 6),
			(ADDED, 5),
		] {
			schedule
				.set_buffer(pid, Self::buffer(buffer))
				.expect("a buffer that drains");
		}
		if flags & OPENING != 0 {
			schedule.open();
		}
		let now = schedule.origin();
		let mut model = Self {
			schedule,
			flags,
			now,
			queued: BTreeMap::new(),
			attached: HashMap::new(),
			items: 0,
			window: Duration::from_millis(u64::from(window) * 8),
			placed: VecDeque::new(),
			psi: Arc::new(Psi::new(NULL_PACKET.to_vec(), CLOCK).expect("a whole packet")),
			stated: HashMap::new(),
			latest: HashMap::new(),
			sections: BTreeMap::new(),
			multiplex: Multiplex::default(),
			counters: HashMap::new(),
			last: None,
			version: 0,
			slots: 0,
			budget: SLOTS,
		};
		model.tables(0);
		if flags & SI != 0 {
			model.si(0);
		}
		model
	}

	/// From a few packets a slot to 15 Mb/s.
	fn rate(rate: u8) -> u64 {
		(4 + u64::from(rate)) * PACKET
	}

	fn buffer(kind: u8) -> Buffer {
		let reach = Duration::from_millis(500);
		match kind % 8 {
			0 => Buffer::new(18_000_000)
				.with_leak(15_000_000)
				.with_decoder(500_000, reach),
			1 => Buffer::new(2_000_000).with_leak(1_000_000).with_decoder(60_000, reach),
			2 => Buffer::new(100_000_000).with_decoder(1_000_000, reach),
			3 => Buffer::new(6_000_000).with_decoder(20_000, Duration::from_millis(90)),
			4 => Buffer::new(400_000).with_transport(480),
			5 => Buffer::new(2_000_000).with_decoder(3_584, Duration::from_millis(80)),
			6 => Buffer::new(2_000_000),
			_ => Buffer::new(10_000_000),
		}
	}

	/// Packets of `section` on `pid`, which the output must carry whole.
	fn section(&mut self, pid: Pid, section: &[u8]) -> Vec<u8> {
		self.stated.insert(section.to_vec(), self.version);
		let mut packets = Vec::new();
		section_packets(&mut packets, pid, section, false).expect("a complete section");
		packets
	}

	/// State the program tables, `size` changing how many packets they take.
	fn tables(&mut self, size: u8) {
		let version = VersionNumber::from_u8((self.version % 32) as u8).expect("five bits");
		self.version += 1;
		let pat = Pat {
			transport_stream_id: 1,
			programs: vec![Association {
				program_number: 1,
				pmt_pid: build::PMT,
			}],
		};
		let clock = match self.flags & ON_VIDEO {
			0 => CLOCK,
			_ => build::VIDEO,
		};
		let pmt = Pmt {
			program_number: 1,
			pcr_pid: Some(clock),
			program_info: Vec::new(),
			streams: (0..=u16::from(size))
				.map(|index| Es {
					stream_type: 0x1b,
					pid: Pid(0x100 + index),
					descriptors: Vec::new(),
				})
				.take(200)
				.collect(),
		};
		let pat = encode_pat(&pat, version).expect("one program fits");
		let pmt = encode_pmt(&pmt, version).expect("200 streams fit");
		let packets = [self.section(Pid::PAT, &pat), self.section(build::PMT, &pmt)].concat();
		self.psi = Arc::new(Psi::new(packets, clock).expect("whole packets"));
	}

	/// State the SI tables from now on, `size` changing how many packets they take. The last goes out
	/// once a version.
	fn si(&mut self, size: u8) {
		let version = (self.version % 32) as u8;
		self.version += 1;
		for (key, section, period) in [
			(SDT, build::sdt(version, &[1]), Some(1_000)),
			(EIT, build::eit(0x4e, version, usize::from(size) * 8), Some(1_000)),
			(EIT_SCHEDULE, build::eit(0x50, version, 500), None),
		] {
			let packets = self.section(key.0, &section);
			let si = match period {
				Some(period) => Si::new(packets, Duration::from_millis(period)),
				None => Si::once(packets),
			};
			self.schedule.set_si(key, si, self.now).expect("whole packets");
		}
	}

	/// State the SDT alone from now on.
	fn sdt(&mut self) {
		let section = build::sdt((self.version % 32) as u8, &[1]);
		self.version += 1;
		let si = Si::new(self.section(SDT.0, &section), Duration::from_secs(1));
		self.schedule.set_si(SDT, si, self.now).expect("whole packets");
	}

	/// Queue `unit`, whose payload is `body` on `pid` and whose decode time is `hold` after it is sent.
	/// Returns whether it was taken: one refused takes its item with it.
	fn push(&mut self, pid: Pid, unit: Unit, body: &[u8], hold: Duration) -> bool {
		let item = (self.items % 3 != 2).then_some(self.items);
		self.items += 1;
		if let Some(item) = item {
			self.schedule.complete(item);
		}
		match self.schedule.push(unit) {
			Ok(()) => {
				assert!(hold <= HOLD_AVC, "a receiver would hold a unit for {hold:?}");
				let (queued, _) = self.queued.entry(pid).or_default();
				queued.extend_from_slice(body);
				let through = queued.len();
				self.attached.extend(item.map(|item| (item, (pid, through))));
				self.budget += SLOTS + body.len() as u64 / 20;
				true
			}
			Err(Error::Unit { .. } | Error::Frame { .. }) => false,
			Err(Error::Hold { limit, .. }) => {
				assert!(hold > limit && limit >= HOLD, "refused a unit held for {hold:?}");
				false
			}
			Err(Error::Blocked(on)) => {
				let ahead = (self.queued.get(&pid)).is_some_and(|(queued, sent)| queued.len() > *sent);
				assert!(
					on == pid && (ahead || pid != PLACED),
					"nothing holds up a unit on {pid}"
				);
				false
			}
			Err(err) => panic!("refused a well-formed unit: {err}"),
		}
	}

	/// The bytes `packets` carry on `pid`.
	fn payload(packets: &[u8], pid: Pid) -> Vec<u8> {
		let mut out = Vec::new();
		for packet in packets.as_chunks::<PACKET_SIZE>().0 {
			if Pid::of(packet) == pid
				&& let Payload::Bytes(bytes) = payload(packet)
			{
				out.extend_from_slice(bytes);
			}
		}
		out
	}

	/// Queue an access unit of `len` bytes on `pid`, in `frames` frames when it packs several.
	fn media(&mut self, pid: Pid, len: usize, lead: u8, frames: u64) {
		let decode = self.now + Duration::from_millis(u64::from(lead & 0x7f));
		let by = decode - Duration::from_micros(u64::from(lead >> 4) * 700);
		let mut unit = match pid {
			build::VIDEO => PesUnit::video(pid, 0),
			_ => PesUnit::audio(pid, 0),
		};
		unit.keyframe = lead & 0x80 != 0;
		let data = vec![self.items as u8; len];
		let mut packets = Vec::new();
		pes_packets(&mut packets, &unit, &data, false).expect("a payload one PES holds");
		let body = Self::payload(&packets, pid);
		let mut unit = Unit::new(pid, Timing { by, decode }, packets).with_keyframe(lead & 0x80 != 0);
		if frames > 1 {
			let each = len / frames as usize;
			let frames = (0..frames).map(|index| Frame {
				decode: decode + Duration::from_millis(21) * index as u32,
				bytes: if index + 1 == frames {
					len - each * (frames as usize - 1)
				} else {
					each
				},
			});
			unit = unit.with_frames(frames.collect());
		}
		self.push(pid, unit, &body, Duration::ZERO);
	}

	/// Queue a section placed `ahead` milliseconds from now, or where a hostile sender puts it: `how`
	/// makes it large, and moves its decode time or its placement by up to 24 days.
	fn placed(&mut self, ahead: u8, how: u8) {
		let far = Duration::from_millis(1 << (how >> 3));
		let at = self.now + Duration::from_millis(ahead.into());
		let (at, decode) = match how >> 1 & 3 {
			0 => (at, at),
			1 => (at, at + far),
			2 => (at + far, at + far),
			_ => (at.saturating_sub(far), at),
		};
		let section = match how & 1 {
			0 => build::cue(ahead.into(), true),
			_ => build::eit(0x4e, ahead & 31, 1_000),
		};
		let mut packets = Vec::new();
		section_packets(&mut packets, PLACED, &section, false).expect("a complete section");
		let body = Self::payload(&packets, PLACED);
		let unit = Unit::placed(PLACED, at, decode, packets).with_prefix(1);
		let begins = self.queued.get(&PLACED).map_or(0, |(queued, _)| queued.len());
		if self.push(PLACED, unit, &body, decode.saturating_sub(at)) {
			let now = self
				.last
				.map_or(Duration::ZERO, |(index, _)| PCR_INTERVAL * index as u32);
			self.placed.push_back((begins, at.max(now) + self.window.max(HOLD) * 2));
		}
	}

	/// At a rate, a placed unit that its own PID and then the multiplex hold up for too long fails the
	/// output instead of queueing on: slot `index` closes at its own multiple of the interval.
	fn trails(&mut self) {
		let Some((index, _)) = self.last.filter(|_| self.flags & PADDED != 0 && !self.schedule.ended()) else {
			return;
		};
		let sent = self.queued.get(&PLACED).map_or(0, |(_, sent)| *sent);
		self.placed.retain(|&(begins, _)| begins >= sent);
		// Slot zero opens before the timeline does, where nothing is due.
		let now = PCR_INTERVAL * index.saturating_sub(1) as u32;
		for &(_, by) in &self.placed {
			assert!(now <= by, "a placed unit due to begin by {by:?} waits at {now:?}");
		}
	}

	/// Check one slot, and the wire it lays out.
	fn slot(&mut self, mut slot: Slot<u32>) {
		self.slots += 1;
		assert!(self.slots <= self.budget, "the schedule runs on without end");
		if let Some((index, pcr)) = self.last {
			assert!(slot.index > index, "slots out of order");
			assert_eq!(slot.discontinuity, slot.index > index + 1, "an unflagged jump");
			// A unit placed days ahead takes the clock past where it wraps.
			let ran = (slot.pcr + PCR_WRAP - pcr) % PCR_WRAP;
			assert!(
				slot.discontinuity || (1..PCR_WRAP / 2).contains(&ran),
				"the PCR ran back"
			);
		}
		self.last = Some((slot.index, slot.pcr));

		let clock = slot.clock.unwrap_or(CLOCK);
		let time = self.schedule.on_wire(slot.pcr);
		let media = slot.packets.len() / PACKET_SIZE;
		let (mut wire, completions) = slot.layout(&adaptation_packet(clock, Some(time)), &NULL_PACKET);
		let packets = wire.as_chunks_mut::<PACKET_SIZE>().0;
		assert_eq!(
			packets.len(),
			usize::from(!slot.clocked) + media + slot.nulls,
			"a slot of another length"
		);
		assert_eq!(Pid::of(&packets[0]), clock, "a slot opens on another PID");
		assert_eq!(pcr(&packets[0]), Some(time), "a slot opens without its PCR");
		number(packets, &mut self.counters);

		let mut completions: VecDeque<_> = completions;
		for (position, packet) in packets.iter().enumerate() {
			let pid = Pid::of(packet);
			if let Payload::Bytes(bytes) = payload(packet)
				&& pid != Pid::NULL
			{
				match self.queued.get_mut(&pid) {
					Some((queued, sent)) => {
						assert_eq!(
							queued.get(*sent..*sent + bytes.len()),
							Some(bytes),
							"payload changed on {pid}"
						);
						*sent += bytes.len();
					}
					None => {
						let (reader, open) = self.sections.entry(pid).or_default();
						assert_ne!(packet[1] & 0x40 != 0, *open, "a section interrupted on {pid}");
						let mut read = Vec::new();
						reader.push(packet, self.multiplex.packet(packet), &mut read).unwrap();
						*open = read.is_empty();
						for section in read {
							let stated = *self.stated.get(&section).expect("a table as stated");
							// Its version numbers come round after 32.
							if self.version < 32 {
								let latest = self.latest.entry((pid, section[0])).or_default();
								assert!(stated >= *latest, "an old table on {pid} follows a new one");
								*latest = stated;
							}
						}
					}
				}
			}
			while let Some((_, items)) = completions
				.front()
				.is_some_and(|(through, _)| *through == position + 1)
				.then(|| completions.pop_front())
				.flatten()
			{
				for item in items {
					let (pid, through) = self.attached.remove(&item).expect("an item returned once");
					assert_eq!(
						self.queued[&pid].1, through,
						"an item returned off its unit's last packet"
					);
				}
			}
		}
		assert!(completions.is_empty(), "an item returned past its slot");
	}

	/// Lay out every slot `known` settles. A unit that misses its deadline drops the timeline.
	fn advance(&mut self, known: Option<u128>) {
		let continuous = self.flags & CONTINUOUS != 0 && known.is_some();
		loop {
			let queued: usize = self.queued.values().map(|(queued, sent)| queued.len() - sent).sum();
			let before = worked();
			let slot = self.schedule.advance(known, continuous);
			let (steps, limit) = (worked() - before, STEPS.0 + STEPS.1 * queued);
			assert!(steps <= limit, "a slot took {steps} steps with {queued} bytes queued");
			match slot {
				Ok(Some(slot)) => {
					self.slot(slot);
					self.trails();
				}
				Ok(None) => return,
				Err(err) => {
					assert!(matches!(err, Error::Late { .. } | Error::Rate { .. }), "failed: {err}");
					assert!(!self.schedule.ended(), "an ended schedule missed a deadline");
					assert!(
						self.schedule.advance(known, continuous).is_err(),
						"an error was forgotten"
					);
					self.clear();
					return;
				}
			}
		}
	}

	/// Drop everything queued, as a switch to another broadcast does.
	fn clear(&mut self) {
		self.schedule.clear();
		assert!(!self.schedule.queued());
		self.queued.clear();
		self.attached.clear();
		self.placed.clear();
		self.sections.clear();
		self.last = None;
	}

	/// End every source and check that all that was queued went out.
	fn finish(&mut self) {
		self.schedule.set_ended(true);
		self.advance(None);
		assert!(self.schedule.is_empty() && !self.schedule.queued());
		for (pid, (queued, sent)) in &self.queued {
			assert_eq!(*sent, queued.len(), "payload lost on {pid}");
		}
		assert!(self.attached.is_empty(), "items lost: {:?}", self.attached);
	}
}

fn run(input: &[u8]) -> bool {
	let mut input = Input(input);
	let Some([flags, window, rate, video]) = input.array() else {
		return false;
	};
	let mut model = Model::new(flags, window, rate, video);
	let padded = flags & PADDED != 0;
	for _ in 0..OPS {
		let Some([op, a, b]) = input.array() else { break };
		let len = usize::from(a) * 32 + usize::from(b);
		match op & 15 {
			0..=2 => model.media(build::VIDEO, len * 4, b, 1),
			3 | 4 => model.media(build::AUDIO, len / 8 + 1, b, 1),
			5 => model.media(build::AUDIO, len / 4 + 8, b, 2 + u64::from(a % 6)),
			6 => model.placed(a, b),
			7 => {
				if a & 1 != 0 {
					model.tables(b);
				}
				let mut tables = Tables::new(model.psi.clone(), padded.then(|| Model::rate(b)));
				if a & 2 != 0 {
					tables.added.push(ADDED);
				}
				model.schedule.lead(tables);
				model.media(build::VIDEO, usize::from(a) * 8, b, 1);
			}
			8 if flags & SI != 0 => model.si(b),
			// SI alone, for longer than a gap is backfilled.
			15 if flags & SI != 0 && a & 1 != 0 => {
				for _ in 0..b {
					model.now += Duration::from_millis(25);
					model.sdt();
				}
				model.budget += SLOTS + u64::from(b);
			}
			9 => model.schedule.raise_rate(Model::rate(b)).expect("a rate with room"),
			10 => model
				.schedule
				.set_buffer(build::VIDEO, Model::buffer(b))
				.expect("a buffer that drains"),
			11 => {
				let psi = model.psi.clone();
				model.schedule.clock_only(psi).expect("tables on PIDs of their own");
			}
			12 => {
				model.finish();
				model.schedule.set_ended(false);
			}
			13 if a < 32 => model.clear(),
			14 => model.media(ADDED, len / 8 + 1, b, 1),
			_ => {}
		}
		model.now += Duration::from_millis(u64::from(op >> 4) * 8);
		model.budget += SLOTS;
		if a & 0x80 != 0 {
			// Every unit still to come decodes from now on, so its window bounds how early it goes.
			let ahead = slot(Duration::from_millis(u64::from(window) * 8 + 150));
			model.advance(Some(slot(model.now).saturating_sub(ahead)));
		}
	}
	model.finish();
	model.slots > 0
}

pub fn schedule(input: &[u8]) -> bool {
	let (ran, usage) = measure(|| run(input));
	CAP.check(input.len(), usage);
	ran
}

pub(super) fn seeds() -> Vec<Vec<u8>> {
	(0..32)
		.map(|flags: u8| {
			let mut rng = Rng::new(flags);
			let mut input = vec![flags, 60, 60 + flags * 4, flags % 8];
			for _ in 0..60 {
				input.extend([rng.draw() as u8, rng.draw() as u8, rng.draw() as u8]);
			}
			input
		})
		.collect()
}
