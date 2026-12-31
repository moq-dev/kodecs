//! A PAT of two sections and the PMTs that it names, through a [`Demux`], as the sender revises them
//! across the version's wrap and old or damaged sections arrive. A PAT in force has to be one that
//! was sent, whole, and only a PMT where it names one counts.

use std::time::Instant;

use klaw::{Disabled, History, ReplayCx};

use crate::Pid;
use crate::demux::{Arrival, Demux};
use crate::packet::PACKET_SIZE;
use crate::psi::{Association, PAT_TABLE_ID, PMT_TABLE_ID, Pat, PatUpdate, section};
use crate::write::{number, section_packets};

/// The first revision is the last version before the wrap.
const VERSION: u8 = 31;
const STREAM: u16 = 7;
const DEPTH: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	/// The next revision of the PAT is in force.
	Revise,
	/// This section of the PAT arrives, of the revision in force.
	Pat(u8),
	/// The same, of the one before.
	Old(u8),
	/// A section arrives with a bad CRC.
	Damaged,
	/// The PMT of this program arrives, where the revision in force has it.
	Pmt(u16),
}

/// Revision `r` moves the first program's PMT each time. The second's stays.
fn pmt_pid(revision: u8, program: u16) -> Pid {
	match program {
		1 => Pid(0x100 + u16::from(revision)),
		_ => Pid(0x200),
	}
}

fn pat(revision: u8) -> Pat {
	Pat {
		transport_stream_id: STREAM,
		programs: [1, 2]
			.map(|program_number| Association {
				program_number,
				pmt_pid: pmt_pid(revision, program_number),
			})
			.to_vec(),
	}
}

fn pat_section(revision: u8, at: u8) -> Vec<u8> {
	let program = u16::from(at) + 1;
	let [high, low] = pmt_pid(revision, program).as_u16().to_be_bytes();
	let version = (VERSION + revision) % 32;
	section(
		PAT_TABLE_ID,
		STREAM,
		version,
		at,
		1,
		&[0, program as u8, 0xe0 | high, low],
	)
}

struct Run {
	demux: Demux,
	/// The revisions that came into force, in order.
	followed: Vec<u8>,
	pmts: usize,
	ignored: usize,
}

struct Multiplex;

impl History for Multiplex {
	type Event = Event;
	type Observation = Run;

	fn events(&self, _: &[Event], _: &Run, out: &mut Vec<Event>) {
		use Event::*;
		out.extend([Revise, Pat(0), Pat(1), Old(0), Old(1), Damaged, Pmt(1), Pmt(2)]);
	}

	fn replay(&self, history: &[Event], cx: &mut ReplayCx) -> Result<Run, Disabled> {
		let arrival = Instant::now();
		let mut counters = std::collections::HashMap::new();
		let mut run = Run {
			demux: Demux::new(false),
			followed: Vec::new(),
			pmts: 0,
			ignored: 0,
		};
		let (mut revision, mut damaged) = (0u8, 0);
		// The revision whose sections come in, and which of them did.
		let mut collected: Option<(u8, [bool; 2])> = None;
		for &event in history {
			let mut table = None;
			let (pid, bytes) = match event {
				Event::Revise => {
					revision += 1;
					continue;
				}
				Event::Pat(at) | Event::Old(at) => {
					let of = match event {
						Event::Old(_) => revision.checked_sub(1).ok_or(Disabled)?,
						_ => revision,
					};
					table = Some((of, at));
					(Pid::PAT, pat_section(of, at))
				}
				Event::Damaged => {
					let mut section = pat_section(revision, 0);
					section[9] ^= 0x55;
					damaged += 1;
					(Pid::PAT, section)
				}
				Event::Pmt(program) => {
					let clock = [0xe3, program as u8, 0xf0, 0];
					(
						pmt_pid(revision, program),
						section(PMT_TABLE_ID, program, 0, 0, 0, &clock),
					)
				}
			};
			let mut packets = Vec::new();
			section_packets(&mut packets, pid, &bytes, false).unwrap();
			number(packets.as_chunks_mut::<PACKET_SIZE>().0, &mut counters);
			run.demux.push(&packets, Arrival::from(arrival));
			// The framer needs the packet after to know the grid, which a null gives it.
			run.demux.push(&crate::write::NULL_PACKET, Arrival::from(arrival));

			let expected = table.and_then(|(of, at)| {
				let (held, sections) = collected.get_or_insert((of, [false; 2]));
				if *held != of {
					(*held, *sections) = (of, [false; 2]);
				}
				let repeats = std::mem::replace(&mut sections[usize::from(at)], true);
				let whole = *sections == [true; 2];
				whole.then(|| match repeats {
					true => PatUpdate::Repeated,
					false => PatUpdate::Changed(pat(of)),
				})
			});
			let (mut update, mut pmts) = (None, Vec::new());
			while let Some(packet) = run.demux.next().unwrap() {
				update = update.or(packet.pat);
				pmts.extend(packet.pmts.iter().map(|pmt| pmt.program_number));
			}
			run.demux.drain();
			cx.require(update == expected, "PatUpdate");
			if let (Some(PatUpdate::Changed(_)), Some((of, _))) = (update, table) {
				run.followed.push(of);
			}
			if let Event::Pmt(program) = event {
				let named = run.followed.last().is_some_and(|&of| pmt_pid(of, program) == pid);
				cx.require(pmts == if named { vec![program] } else { vec![] }, "PmtWhereNamed");
				let clock = run.demux.clock(Pid(0x300 + program));
				cx.require(!named || clock.is_some(), "ClockNamed");
				run.pmts += usize::from(named);
				run.ignored += usize::from(!named);
			}
		}
		let errors = run.demux.crc_errors().values().sum::<u64>();
		cx.require(errors == damaged, "CrcErrors");
		Ok(run)
	}
}

#[test]
fn versions() {
	let coverage = klaw::history(Multiplex)
		.up_to(DEPTH)
		.cover("followed a revision past the wrap", |_, run| run.followed == [0, 1])
		.cover("a PMT where it was before", |_, run| {
			run.ignored > 0 && !run.followed.is_empty()
		})
		.cover("both PMTs", |_, run| run.pmts == 2)
		.check()
		.unwrap();
	assert!(coverage.stats.distinct > 50_000, "{:?}", coverage.stats);
}
