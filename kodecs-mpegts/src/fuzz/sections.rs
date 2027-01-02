//! `mpegts_sections`: `offset(8)`, then packets as `flags at(8) packet(188)`. `flags` bits 0 and 1
//! judge the packet, bit 2 keeps the last packet's `at` counting instead of jumping to its own, and
//! bit 3 has it carry on a section however its header reads. `offset` shifts the splices read.

use std::sync::Arc;
use std::time::Duration;

use super::usage::{Cap, measure};
use super::{Input, build};
use crate::Pid;
use crate::clock::{Pcr, ProgramClock};
use crate::health::Continuation;
use crate::packet::{PACKET_SIZE, SectionReassembler};
use crate::pes::{Sections, Staging};
use crate::psi::crc_ok;
use crate::si::is_complete_section;
use crate::write::{adjust_splice, section_packets, splice_lead, whole_pes_packets};

const VERDICT: u8 = 3;
const FOLLOWS: u8 = 4;
const CARRIES: u8 = 8;

const FIELD: i128 = 1 << 33;
const CAP: Cap = Cap {
	peak: (1 << 16, 64),
	allocated: (1 << 16, 256),
	work: (1 << 12, 64),
};

/// Reads ANSI/SCTE 35 syntax a field at a time, as its tables print it, to check
/// [`splice_lead`]'s byte offsets against.
struct Bits<'a> {
	bytes: &'a [u8],
	at: usize,
}

impl Bits<'_> {
	fn read(&mut self, bits: usize) -> Option<u64> {
		(0..bits).try_fold(0, |value, _| {
			let bit = self.bytes.get(self.at / 8)? >> (7 - self.at % 8) & 1;
			self.at += 1;
			Some(value << 1 | u64::from(bit))
		})
	}

	/// A `splice_time()`: its `pts_time`, if specified.
	fn splice_time(&mut self) -> Option<Option<u64>> {
		if self.read(1)? == 0 {
			self.read(7)?;
			return Some(None);
		}
		self.read(6)?;
		self.read(33).map(Some)
	}
}

/// The splice times of a sealed `splice_info_section()`, adjusted, or `None` where it has no
/// readable command that waits for one.
fn splice_times(section: &[u8]) -> Option<Vec<u64>> {
	let mut bits = Bits {
		bytes: &section[..section.len().checked_sub(4)?],
		at: 0,
	};
	let table_id = bits.read(8)?;
	bits.read(16)?; // syntax and private indicators, sap_type, section_length
	let protocol_version = bits.read(8)?;
	let encrypted = bits.read(1)? != 0;
	bits.read(6)?; // encryption_algorithm
	let adjustment = bits.read(33)?;
	bits.read(8 + 12)?; // cw_index, tier
	let command_length = bits.read(12)? as usize;
	let command_type = bits.read(8)?;
	if table_id != 0xfc || protocol_version != 0 || encrypted {
		return None;
	}
	let rest = &bits.bytes[bits.at / 8..];
	let mut bits = Bits {
		// 0xFFF is a length left unspecified.
		bytes: if command_length == 0xfff {
			rest
		} else {
			rest.get(..command_length)?
		},
		at: 0,
	};
	let mut times = Vec::new();
	match command_type {
		6 => times.extend(bits.splice_time()?),
		5 => {
			bits.read(32)?; // splice_event_id
			let cancelled = bits.read(1)? != 0;
			bits.read(7 + 1)?; // reserved, out_of_network_indicator
			let program_splice = bits.read(1)? != 0;
			bits.read(1)?; // duration_flag
			let immediate = bits.read(1)? != 0;
			bits.read(4)?; // event_id_compliance_flag, reserved
			if cancelled || immediate {
				return None;
			}
			if program_splice {
				times.extend(bits.splice_time()?);
			} else {
				for _ in 0..bits.read(8)? {
					bits.read(8)?; // component_tag
					times.extend(bits.splice_time()?);
				}
			}
		}
		_ => return None,
	}
	Some(times.iter().map(|time| (time + adjustment) % FIELD as u64).collect())
}

/// Check a section's lead against [`splice_times`], and that shifting its media and it alike keeps it.
fn splice(section: &[u8], offset: i128) {
	let place = offset.rem_euclid(1 << 40) as u64 + (1 << 34);
	let lead = splice_lead(section, place);
	let expected = splice_times(section).filter(|_| crc_ok(section)).and_then(|times| {
		// Each time is the one within half a wrap of `place`, so the earliest is the least ahead.
		let ahead = times.iter().map(|&time| {
			let ahead = (i128::from(time) - i128::from(place)).rem_euclid(FIELD);
			if ahead >= FIELD / 2 { ahead - FIELD } else { ahead }
		});
		let ahead = u64::try_from(ahead.min()?).ok()?;
		Some(Duration::from_nanos(ahead * 100_000 / 9))
	});
	assert_eq!(lead, expected, "{section:x?} placed at {place}");

	let mut moved = section.to_vec();
	adjust_splice(&mut moved, offset);
	assert_eq!(crc_ok(&moved), crc_ok(section));
	let place = u64::try_from(i128::from(place) + offset.rem_euclid(FIELD)).expect("both terms are small");
	if lead.is_some() {
		assert_eq!(splice_lead(&moved, place), lead, "a splice left its media");
	}
	adjust_splice(&mut moved, -offset);
	assert_eq!(moved, section, "adjusting back changed the section");
}

fn run(input: &[u8]) -> bool {
	let mut input = Input(input);
	let Some(offset) = input.array().map(i64::from_le_bytes) else {
		return false;
	};
	let staging = Arc::<Staging>::default();
	let mut sections = Sections::new(staging.clone());
	// Told no offsets, it reads the same sections.
	let mut plain = SectionReassembler::default();
	let mut clock = ProgramClock::default();
	clock.pcr(Pcr::new(0, 0, 0, std::time::Instant::now()));
	let mut at = 0u64;
	let mut read = false;
	while let (Some(flags), Some(jump), Some(mut packet)) = (input.u8(), input.array(), input.array::<PACKET_SIZE>()) {
		packet[0] = 0x47;
		if flags & CARRIES != 0 {
			packet[1] &= !0x40;
			packet[3] = packet[3] & 0x0f | 0x10;
		}
		at = match flags & FOLLOWS {
			0 => u64::from_le_bytes(jump),
			_ => at.saturating_add(PACKET_SIZE as u64),
		};
		let continuation = match flags & VERDICT {
			0 => Continuation::Contiguous,
			1 => Continuation::Broken,
			2 => Continuation::Duplicate,
			_ => Continuation::Corrupt,
		};
		let placed = sections
			.push(&packet, continuation, at, Some(&clock))
			.expect("one section fits the budget");
		let mut expected = Vec::new();
		plain.push(&packet, continuation, &mut expected).unwrap();
		assert!(
			placed.iter().map(|section| section.data()).eq(expected.iter()),
			"offsets changed the sections"
		);
		let held = expected.iter().map(Vec::len).sum::<usize>() + plain.held();
		assert_eq!(staging.usage().0, held, "staging is not what is held");
		for section in &mut expected {
			read = true;
			assert!(is_complete_section(section));
			splice(section, offset.into());
			// A guessed CRC never matches, so seal it to reach past the check.
			if section.len() >= 14 {
				build::reseal(section);
				splice(section, offset.into());
			}
		}
	}
	drop(sections);
	assert_eq!(staging.usage(), (0, 0));
	read
}

pub fn sections(input: &[u8]) -> bool {
	let (ran, usage) = measure(|| run(input));
	CAP.check(input.len(), usage);
	ran
}

pub(super) fn seeds() -> Vec<Vec<u8>> {
	let seed = |offset: i64, flags: u8, at: u64, packets: &[u8]| {
		let mut out = offset.to_le_bytes().to_vec();
		for packet in packets.as_chunks::<PACKET_SIZE>().0 {
			out.push(flags);
			out.extend(at.to_le_bytes());
			out.extend(packet);
		}
		out
	};
	let packets = |section: &[u8]| {
		let mut packets = Vec::new();
		section_packets(&mut packets, build::CUES, section, false).unwrap();
		packets
	};
	// Components with a time, without one, and with an earlier one.
	let mut components = vec![0, 0, 0, 1, 0x7f, 0x8f, 3];
	components.extend([1, 0xfe, 0, 0x1b, 0x77, 0x40, 2, 0x7f, 3, 0xfe, 0, 0x0d, 0xbb, 0xa0]);
	components.extend([0, 1, 0, 0]);
	let mut body = vec![0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xf0, components.len() as u8, 5];
	body.extend_from_slice(&components);
	body.extend_from_slice(&[0, 0]);
	// Sections back to back in one payload, the second split across packets.
	let long = build::eit(0x4e, 0, 300);
	let joined = [&[0][..], &build::cue(900_000, true), &long, &build::cue(900_000, false)].concat();
	let mut back_to_back = Vec::new();
	whole_pes_packets(&mut back_to_back, Pid(0x102), &joined, false).unwrap();
	vec![
		seed(0, 0, 0, &packets(&build::section(0xfc, &body))),
		seed(1_000, FOLLOWS, 0, &packets(&build::cue(900_000, true))),
		seed(-1_000, 0, u64::MAX, &packets(&build::cue(900_000, false))),
		seed(5, 0, 0, &back_to_back),
		seed(5, FOLLOWS, 0, &packets(&build::eit(0x4e, 0, 2_000))),
	]
}
