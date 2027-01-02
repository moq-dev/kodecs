//! One PID's packets, over a transport that loses, repeats and damages them. The sections joined on
//! the verdicts have to be ones that were sent, whole.

use klaw::{Disabled, History, ReplayCx};

use crate::Pid;
use crate::health::{Continuation, Multiplex};
use crate::packet::{PACKET_SIZE, SectionReassembler, TsPacket};
use crate::write::{adaptation_packet, section_packets};

const PID: Pid = Pid(0x42);
/// The packets a section takes: the first one's payload has a pointer field.
const PACKETS: usize = 3;
/// Two sections, and a fault.
const DEPTH: usize = 7;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	/// The next packet of the sections arrives.
	Send,
	/// The transport loses this many of them.
	Lose(u8),
	/// The packet just sent arrives again.
	Repeat,
	/// The next packet arrives, flagged as damaged.
	Damage,
	/// A packet without a payload arrives, which repeats the counter.
	Clock,
	/// One arrives whose counter is always 0.
	Stuck,
	/// The sender declares a break: another section starts, at another counter.
	Break,
}

/// The sender: section `n` is full of the byte `n`.
struct Sender {
	section: u8,
	packet: usize,
	cc: u8,
}

fn section(n: u8) -> Vec<u8> {
	let len = 183 + 184 * (PACKETS - 1);
	let mut section = vec![n; len];
	section[..3].copy_from_slice(&[0xfc, 0x30 | ((len - 3) >> 8) as u8, (len - 3) as u8]);
	section
}

impl Sender {
	fn next(&mut self, flag: bool) -> TsPacket {
		let mut packets = Vec::new();
		section_packets(&mut packets, PID, &section(self.section), flag).unwrap();
		let mut packet = packets.as_chunks::<PACKET_SIZE>().0[self.packet];
		self.cc = (self.cc + 1) % 16;
		packet[3] |= self.cc;
		self.packet += 1;
		if self.packet == packets.len() / PACKET_SIZE {
			(self.section, self.packet) = (self.section + 1, 0);
		}
		packet
	}
}

struct Run {
	/// The counter of the last payload that arrived, if known, to see a gap by.
	chained: Option<u8>,
	/// The payloads lost since then.
	lost: u8,
	/// The other counter that the last packet without a payload had since then.
	stray: Option<u8>,
	/// The last event's packet, if it may arrive again, and how often it did.
	repeat: Option<(TsPacket, u64)>,
	sections: Vec<Vec<u8>>,
	/// Continuity errors as the sender knows them.
	gaps: u64,
	copies: u64,
	/// The packets whose counter was stuck at another.
	stuck: u64,
}

struct Transport;

impl History for Transport {
	type Event = Event;
	type Observation = Run;

	fn events(&self, _: &[Event], _: &Run, out: &mut Vec<Event>) {
		use Event::*;
		out.extend([Send, Lose(1), Lose(15), Repeat, Damage, Clock, Stuck, Break]);
	}

	fn replay(&self, history: &[Event], cx: &mut ReplayCx) -> Result<Run, Disabled> {
		let mut sender = Sender {
			section: 0,
			packet: 0,
			cc: 12,
		};
		let mut multiplex = Multiplex::default();
		let mut reader = SectionReassembler::default();
		let mut run = Run {
			chained: None,
			lost: 0,
			stray: None,
			repeat: None,
			sections: Vec::new(),
			gaps: 0,
			copies: 0,
			stuck: 0,
		};
		for &event in history {
			let repeat = run.repeat.take();
			let (packet, expected) = match event {
				Event::Lose(count) => {
					// Sixteen leave the counter in step, which no receiver can see.
					if run.lost + count > 15 {
						return Err(Disabled);
					}
					for _ in 0..count {
						sender.next(false);
					}
					run.lost += count;
					continue;
				}
				Event::Send => {
					let packet = sender.next(false);
					run.repeat = Some((packet, 0));
					let gap = run.chained.is_some() && run.lost > 0;
					// A clock just before it already showed the loss.
					let shown = run.stray.is_some_and(|cc| (cc + 1) % 16 == sender.cc);
					run.gaps += u64::from(gap && !shown);
					let expected = if gap {
						Continuation::Broken
					} else {
						Continuation::Contiguous
					};
					(packet, expected)
				}
				Event::Repeat => {
					let (packet, copies) = repeat.ok_or(Disabled)?;
					run.repeat = Some((packet, copies + 1));
					run.copies += u64::from(copies > 0);
					(packet, Continuation::Duplicate)
				}
				Event::Damage => {
					let mut packet = sender.next(false);
					packet[1] |= 0x80;
					(packet, Continuation::Corrupt)
				}
				Event::Clock | Event::Stuck => {
					let cc = if event == Event::Clock { sender.cc } else { 0 };
					let mut packet = adaptation_packet(PID, None);
					packet[3] |= cc;
					run.stuck += u64::from(cc != sender.cc);
					// Counted, but no payload is known to be missing around it.
					if run.chained.is_some_and(|last| last != cc) && run.stray != Some(cc) {
						run.gaps += 1;
						run.stray = Some(cc);
					}
					// The payload before it may still arrive again.
					run.repeat = repeat;
					(packet, Continuation::Contiguous)
				}
				Event::Break => {
					if sender.packet > 0 {
						(sender.section, sender.packet) = (sender.section + 1, 0);
					}
					sender.cc = (sender.cc + 4) % 16;
					(sender.next(true), Continuation::Broken)
				}
			};
			let continuation = multiplex.packet(&packet);
			cx.require(continuation == expected, "Verdict");
			reader.push(&packet, continuation, &mut run.sections).unwrap();
			match event {
				Event::Send | Event::Break => run.chained = Some(sender.cc),
				Event::Damage => run.chained = None,
				_ => continue,
			}
			run.lost = 0;
			run.stray = None;
		}
		let errors = multiplex.errors().totals().continuity_count_error;
		cx.require(errors == run.gaps + run.copies, "ErrorCount");
		let mut last = None;
		for read in &run.sections {
			cx.require(*read == section(read[3]), "SplicedSection");
			cx.require(last < Some(read[3]), "SectionOrder");
			last = Some(read[3]);
		}
		Ok(run)
	}
}

#[test]
fn chains() {
	let coverage = klaw::history(Transport)
		.up_to(DEPTH)
		.cover("two sections", |_, run| run.sections.len() == 2)
		.cover("a section after a loss", |_, run| {
			run.gaps > 0 && !run.sections.is_empty()
		})
		.cover("a section around stuck clocks", |_, run| {
			!run.sections.is_empty() && run.stuck > 1
		})
		.cover("a third copy", |_, run| run.copies > 0)
		.check()
		.unwrap();
	assert!(coverage.stats.distinct > 200_000, "{:?}", coverage.stats);
}

/// The public demux batch path keeps the same continuity verdict as the model's
/// one-packet oracle, including duplicates, gaps, and transport errors.
#[test]
fn demux_batch_matches_continuity_oracle() {
	use crate::demux::Demux;

	let mut oracle = Multiplex::default();
	let mut demux = Demux::default();
	let mut previous = [0u8; PACKET_SIZE];
	let mut cc = 0u8;
	let mut input = Vec::new();
	let mut expected = Vec::new();
	for index in 0..64 {
		let mut packet = [0u8; PACKET_SIZE];
		packet[0] = 0x47;
		packet[1] = (PID.as_u16() >> 8) as u8;
		packet[2] = PID.as_u16() as u8;
		packet[3] = 0x10 | cc;
		packet[4..].fill(index as u8);
		if index == 12 {
			packet = previous;
		} else if index == 27 {
			cc = cc.wrapping_add(2) & 0x0f;
			packet[3] = 0x10 | cc;
		} else {
			cc = cc.wrapping_add(1) & 0x0f;
			packet[3] = 0x10 | cc;
		}
		if index == 45 {
			packet[1] |= 0x80;
		}
		expected.push(oracle.packet(&packet));
		input.extend_from_slice(&packet);
		previous = packet;
	}
	demux.push(&input, std::time::Instant::now().into());
	for (index, expected) in expected.into_iter().enumerate() {
		let actual = demux.next().unwrap().unwrap().continuation;
		assert_eq!(actual, expected, "packet {index}");
	}
	assert_eq!(demux.errors().totals(), oracle.errors().totals());
}
