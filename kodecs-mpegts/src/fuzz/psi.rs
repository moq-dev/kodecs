//! `mpegts_psi`: `flags service(2) sections...`. Flag bit 0 gives every section a good CRC, and
//! bit 1 reads the bytes as descriptors.

use std::collections::HashMap;

use bytes::Bytes;

use super::usage::{Cap, measure};
use super::{Input, build};
use crate::Pid;
use crate::descriptor::{Descriptor, dvb_dolby, opus_config, opus_descriptors, registered};
use crate::health::Multiplex;
use crate::packet::{Listing, PACKET_SIZE, PatReader, SectionReassembler, VersionNumber, select};
use crate::psi::{Association, Es, Pat, PatUpdate, Pmt, crc_ok, encode_pat, encode_pmt};
use crate::si::{Identity, identity, is_complete_section, long_form, sdt_service, si_interval, split_sections};
use crate::write::{number, section_packets};

const SEALED: u8 = 1;
const DESCRIPTORS: u8 = 2;

const CAP: Cap = Cap {
	peak: (1 << 16, 256),
	allocated: (1 << 16, 1024),
	work: (1 << 12, 64),
};

/// Read `descriptors` as every consumer of a PMT does.
fn descriptors(descriptors: &[Descriptor]) {
	registered(descriptors, b"CUEI");
	dvb_dolby(descriptors);
	let _ = crate::video::temporal_poc(descriptors);
	if let Ok(config) = opus_config(descriptors) {
		assert!((1..=255).contains(&config.channels));
		match config.mapping {
			None => assert!(config.channels <= 2),
			Some(mapping) => {
				assert_eq!(mapping.table.len(), config.channels as usize);
				assert!(mapping.coupled <= mapping.streams && mapping.streams > 0);
				let decoded = u16::from(mapping.streams) + u16::from(mapping.coupled);
				assert!(
					mapping
						.table
						.iter()
						.all(|&entry| entry == 255 || u16::from(entry) < decoded)
				);
			}
		}
	}
}

/// A PMT that parses is written back the same, wherever one section holds it.
fn pmt(section: &[u8]) {
	let Some(pmt) = Pmt::parse(section) else { return };
	assert_eq!(Listing::table(&pmt).len(), pmt.streams.len(), "a PID listed twice");
	descriptors(&pmt.program_info);
	for stream in &pmt.streams {
		descriptors(&stream.descriptors);
	}
	let version = VersionNumber::from_u8(section[5] >> 1 & 31).expect("five bits");
	match encode_pmt(&pmt, version) {
		Ok(written) => assert_eq!(Pmt::parse(&written), Some(pmt)),
		Err(_) => assert!(section.len() > 1024, "a legal PMT does not encode"),
	}
}

/// The PAT that `sections` state, collected the slow way: every section of one version, in order.
#[derive(Default)]
struct Collected {
	held: Option<(u8, u16, u8)>,
	sections: std::collections::BTreeMap<u8, Vec<u8>>,
	/// A section new to the table arrived since it was last whole.
	fresh: bool,
}

impl Collected {
	fn push(&mut self, section: &[u8]) -> Option<PatUpdate> {
		let valid = section.len() >= 12
			&& section.len() <= 1024
			&& section[0] == 0
			&& section[1] & 0x80 != 0
			&& section[5] & 1 == 1
			&& section[6] <= section[7]
			&& (section.len() - 12).is_multiple_of(4)
			&& crc_ok(section);
		if !valid {
			return None;
		}
		let entries: Vec<u8> = section[8..section.len() - 4]
			.as_chunks::<4>()
			.0
			.iter()
			.flat_map(|&[a, b, c, d]| [a, b, c & 0x1f, d])
			.collect();
		let key = (
			section[5] >> 1 & 31,
			u16::from_be_bytes([section[3], section[4]]),
			section[7],
		);
		let conflicts = self.sections.get(&section[6]).is_some_and(|held| *held != entries);
		if self.held != Some(key) || conflicts {
			self.sections.clear();
			self.held = Some(key);
		}
		self.fresh |= self.sections.insert(section[6], entries).is_none();
		if self.sections.len() <= usize::from(section[7]) {
			return None;
		}
		if !std::mem::take(&mut self.fresh) {
			return Some(PatUpdate::Repeated);
		}
		Some(PatUpdate::Changed(Pat {
			transport_stream_id: key.1,
			programs: self
				.sections
				.values()
				.flat_map(|entries| entries.as_chunks::<4>().0)
				.map(|&[a, b, c, d]| Association {
					program_number: u16::from_be_bytes([a, b]),
					pmt_pid: Pid(u16::from_be_bytes([c, d])),
				})
				.collect(),
		}))
	}
}

/// Send every section on PID 0, one after another, and read them back.
fn packetized(sections: &[Bytes]) {
	let (mut counters, mut multiplex) = (HashMap::<Pid, u8>::new(), Multiplex::default());
	let (mut reassembler, mut reader, mut model) = (
		SectionReassembler::default(),
		PatReader::default(),
		Collected::default(),
	);
	let mut bad = 0;
	for section in sections {
		let mut packets = Vec::new();
		section_packets(&mut packets, Pid::PAT, section, false).expect("a complete section");
		let packets = packets.as_chunks_mut::<PACKET_SIZE>().0;
		number(packets, &mut counters);
		let (mut read, mut update) = (Vec::new(), None);
		for packet in packets.iter() {
			let continuation = multiplex.packet(packet);
			reassembler.push(packet, continuation, &mut read).unwrap();
			assert!(update.is_none(), "a table before its section");
			update = reader.push(packet, continuation, &mut bad).unwrap();
		}
		// 0xff is stuffing, and no section is longer than 4096 bytes.
		let kept = section[0] != 0xff && section.len() <= 4096;
		assert_eq!(read, if kept { vec![section.to_vec()] } else { Vec::new() });
		assert_eq!(update, model.push(section));
		if let Some(PatUpdate::Changed(pat)) = update {
			let _ = select(None, &pat);
			if let Ok(written) = encode_pat(&pat, VersionNumber::default()) {
				let mut single = Collected::default();
				assert_eq!(single.push(&written), Some(PatUpdate::Changed(pat)));
			}
		}
	}
}

fn run(input: &[u8]) -> bool {
	let mut input = Input(input);
	let Some([flags, high, low]) = input.array() else {
		return false;
	};
	let service = u16::from_be_bytes([high, low]);
	if flags & DESCRIPTORS != 0 {
		let mut listed = Vec::new();
		while let Some([tag, len]) = input.array() {
			listed.push(Descriptor {
				tag,
				data: Bytes::copy_from_slice(input.take(len.into())),
			});
		}
		descriptors(&listed);
		return true;
	}
	let payload = Bytes::copy_from_slice(input.0);
	let mut sections = split_sections(&payload);
	let whole: usize = sections.iter().map(Bytes::len).sum();
	assert_eq!(sections.concat(), payload[..whole], "sections lost");
	if flags & SEALED != 0 {
		for section in &mut sections {
			if section.len() >= 8 {
				let mut sealed = section.to_vec();
				build::reseal(&mut sealed);
				*section = sealed.into();
			}
		}
	}
	for section in &sections {
		assert!(is_complete_section(section));
		assert_eq!(long_form(section), identity(section) != Identity::Table);
		si_interval(section[0]);
		pmt(section);
	}
	if let Some(sdt) = sdt_service(&sections, service) {
		assert!(is_complete_section(&sdt) && crc_ok(&sdt));
		assert_eq!(sdt[11..13], service.to_be_bytes());
		let again = sdt_service([&Bytes::from(sdt.clone())], service);
		assert_eq!(again, Some(sdt), "a filtered SDT loses its service");
	}
	packetized(&sections);
	!sections.is_empty()
}

pub fn psi(input: &[u8]) -> bool {
	let (ran, usage) = measure(|| run(input));
	CAP.check(input.len(), usage);
	ran
}

pub(super) fn seeds() -> Vec<Vec<u8>> {
	let pat = |version: u8, number: u8, last: u8, entries: usize| {
		let mut body = vec![0, 1, 0xc1 | (version << 1), number, last];
		body.extend([0, 1, 0xf0, 0].repeat(entries));
		build::section(0, &body)
	};
	let es = |stream_type, pid, descriptors| Es {
		stream_type,
		pid: Pid(pid),
		descriptors,
	};
	let pmt = Pmt {
		program_number: 1,
		pcr_pid: None,
		program_info: opus_descriptors(8),
		streams: vec![es(6, 0x101, opus_descriptors(2)), es(0x1b, 0x100, Vec::new())],
	};
	let pmt = encode_pmt(&pmt, VersionNumber::default()).unwrap();
	let mut out = vec![
		// One PAT, a revision in two sections, a repeat, then its second section revised.
		[
			&[0, 0, 1][..],
			&pat(0, 0, 0, 2),
			&pat(1, 1, 1, 3),
			&pat(1, 0, 1, 200),
			&pat(1, 0, 1, 200),
			&pat(1, 1, 1, 4),
		]
		.concat(),
		[&[SEALED, 0, 2][..], &pmt, &pmt].concat(),
		[
			&[SEALED, 0, 2][..],
			&build::sdt(0, &[1, 2, 3]),
			&build::sdt(1, &[2]),
			&build::eit(0x4e, 0, 1200),
			&build::eit(0x50, 3, 4000),
			&build::cue(90_000, true),
			&[0x70, 0x70, 5, 1, 2, 3, 4, 5],
		]
		.concat(),
	];
	// Each Opus channel layout, the explicit ones bit-packed, and both AVC timing descriptors.
	let mut layouts = vec![DESCRIPTORS, 0, 0];
	layouts.extend([0x7f, 9, 0x80, 0x81, 6, 1, 0b0111_0000, 0b0101_0011, 0b1000_0000, 0, 0]);
	out.push(layouts);
	for code in [0, 5, 0x80, 0x84] {
		out.push(vec![
			DESCRIPTORS,
			0,
			0,
			0x7f,
			2,
			0x80,
			code,
			0x2a,
			2,
			0,
			0xc0,
			0x6a,
			1,
			0,
		]);
	}
	out
}
