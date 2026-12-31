//! `mpegts_pes`: `flags stream_type offset(8) cut bytes...`. Flag bit 0 reads the bytes as a
//! section, bit 1 makes them a sealed SCTE-35 one, and bit 2 as a payload to write. `cut` is the
//! first fragment's length.

use std::sync::Arc;

use super::demux::Route;
use super::usage::{Cap, measure};
use super::{Input, build};
use crate::Pid;
use crate::clock::{Pcr, ProgramClock};
use crate::demux::Demux;
use crate::descriptor::{opus_es_payload, opus_packets};
use crate::health::Multiplex;
use crate::packet::{PACKET_SIZE, random_access_indicator};
use crate::pes::{Header, Pes, Sections, Staging};
use crate::psi::{PesStart, crc_ok};
use crate::si::is_complete_section;
use crate::write::{
	NULL_PACKET, PesPacket, PesUnit, adjust_splice, number, pes_packets, rebase, section_packets, splice_lead,
	whole_pes_packets,
};

const SECTION: u8 = 1;
const CUE: u8 = 2;
const WRITTEN: u8 = 4;

const FIELD: i128 = 1 << 33;
const CAP: Cap = Cap {
	peak: (1 << 16, 64),
	allocated: (1 << 16, 256),
	work: (1 << 12, 64),
};

/// What an import assembles from `packets`, on one PID, ending the PES they leave open.
fn assemble(packets: &mut [u8], whole: bool) -> Vec<Pes> {
	number(
		packets.as_chunks_mut::<PACKET_SIZE>().0,
		&mut std::collections::HashMap::<Pid, u8>::new(),
	);
	let mut demux = Demux::default();
	let now = std::time::Instant::now();
	demux.push(packets, now.into());
	// A lone packet is no grid to lock onto.
	demux.push(&NULL_PACKET, now.into());
	let (staging, mut route) = (Arc::<Staging>::default(), Route::default());
	let mut clock = ProgramClock::default();
	clock.pcr(Pcr::new(0, 0, 0, std::time::Instant::now()));
	let mut out = Vec::new();
	while let Some(packet) = demux.next().unwrap() {
		if packet.pid == Pid::NULL {
			continue;
		}
		let span = clock.span(packet.offset);
		out.extend(
			route
				.packet(packet.pkt, packet.continuation, &staging, span, whole)
				.into_iter()
				.flatten(),
		);
	}
	out.extend(route.finish());
	out
}

/// Parse `bytes` whole and in fragments, and carry it through a transport stream.
fn read(bytes: &[u8], stream_type: u8, offset: i128, cut: usize) -> bool {
	let whole = PesStart::parse(bytes);
	if let Ok(start) = &whole {
		assert_eq!([start.header, start.data].concat(), bytes, "bytes lost off a header");
		assert!(
			start
				.pts
				.into_iter()
				.chain(start.dts)
				.all(|time| i128::from(time) < FIELD)
		);
	}

	// The header split anywhere reads the same as whole.
	let staging = Arc::<Staging>::default();
	let mut header = Header::new(staging.clone(), None);
	let mut at = 0;
	let mut len = cut % 184 + 1;
	let split = loop {
		let end = (at + len).min(bytes.len());
		if at == end {
			break None;
		}
		match header.push(&bytes[at..end]) {
			Ok(Some(start)) => break Some(Ok((start.header.to_vec(), start.pts, start.dts, start.data_len))),
			Ok(None) => (at, len) = (end, 1),
			Err(_) => break Some(Err(())),
		}
	};
	match (&whole, split) {
		(Ok(start), Some(Ok(split))) => {
			assert_eq!((start.header.to_vec(), start.pts, start.dts, start.data_len), split);
		}
		(Err(_), None | Some(Err(()))) => {}
		(whole, split) => panic!("whole {:?} but split {split:?}", whole.as_ref().err()),
	}
	drop(header);
	assert_eq!(staging.usage(), (0, 0));

	let mut moved = bytes.to_vec();
	rebase(&mut moved, offset);
	if let Ok(start) = &whole {
		let start = (start.pts, start.dts);
		let back = PesStart::parse(&moved).expect("a rebased PES stays well-formed");
		let shift = |time: Option<u64>| time.map(|time| (i128::from(time) + offset).rem_euclid(FIELD) as u64);
		assert_eq!((back.pts, back.dts), (shift(start.0), shift(start.1)));
	}
	rebase(&mut moved, -offset);
	assert_eq!(moved, bytes, "rebasing back changed the PES");

	let Ok(packet) = PesPacket::parse(bytes, stream_type) else {
		return whole.is_ok();
	};
	if let Ok(units) = opus_packets(&bytes[packet.payload..]) {
		let written: Vec<u8> = units.iter().flat_map(|unit| opus_es_payload(unit)).collect();
		assert_eq!(opus_packets(&written).expect("written units"), units);
	}
	let mut packets = Vec::new();
	whole_pes_packets(&mut packets, build::VIDEO, bytes, false).expect("a PES has bytes");
	let assembled = assemble(&mut packets, true);
	let [pes] = &assembled[..] else {
		panic!("a whole PES arrived as {}", assembled.len());
	};
	assert_eq!((pes.data(), pes.pts, pes.dts), (bytes, packet.pts, packet.dts));
	true
}

/// Write `payload` as a PES and read it back.
fn write(payload: &[u8], stream_type: u8, offset: u64, cut: u8) -> bool {
	let payload = &payload[..payload.len().min(65_000)];
	let mut unit = match cut & 1 {
		0 => PesUnit::audio(build::AUDIO, offset),
		_ => PesUnit::video(build::AUDIO, offset),
	};
	unit.keyframe = cut & 2 != 0;
	unit.dts = (cut & 4 != 0).then_some(offset.wrapping_sub(u64::from(stream_type) << 8));
	let mut packets = Vec::new();
	pes_packets(&mut packets, &unit, payload, cut & 8 != 0).expect("a payload one PES holds");
	let first = packets.first_chunk().expect("a PES has a packet");
	assert_eq!(random_access_indicator(first), unit.keyframe);
	assert_eq!(crate::packet::discontinuity_indicator(first), cut & 8 != 0);
	let assembled = assemble(&mut packets, false);
	let [pes] = &assembled[..] else {
		panic!("a written PES arrived as {}", assembled.len());
	};
	let field = |time: u64| time & ((1 << 33) - 1);
	assert_eq!(
		(pes.data(), pes.pts, pes.dts),
		(payload, Some(field(unit.pts)), unit.dts.map(field))
	);
	assert!(!pes.truncated());
	true
}

/// Shift a section's splice times there and back, and carry it through a transport stream.
fn section(flags: u8, bytes: &[u8], offset: i128) -> bool {
	let mut section = bytes[..bytes.len().min(4096)].to_vec();
	if flags & CUE != 0 && section.len() >= 14 {
		let len = section.len() - 3;
		section[0] = 0xfc;
		section[1] = section[1] & 0xf0 | (len >> 8) as u8;
		section[2] = len as u8;
		build::reseal(&mut section);
	}
	let place = offset.rem_euclid(1 << 40) as u64 + (1 << 34);
	let lead = splice_lead(&section, place);
	let mut moved = section.clone();
	adjust_splice(&mut moved, offset);
	assert_eq!(crc_ok(&moved), crc_ok(&section));
	if moved != section {
		let place = u64::try_from(i128::from(place) + offset.rem_euclid(FIELD)).expect("both terms are small");
		assert_eq!(splice_lead(&moved, place), lead, "a splice left its media");
	}
	adjust_splice(&mut moved, -offset);
	assert_eq!(moved, section, "adjusting back changed the section");

	if !is_complete_section(&section) {
		return false;
	}
	let mut packets = Vec::new();
	section_packets(&mut packets, build::CUES, &section, false).expect("a complete section");
	number(
		packets.as_chunks_mut::<PACKET_SIZE>().0,
		&mut std::collections::HashMap::<Pid, u8>::new(),
	);
	let staging = Arc::<Staging>::default();
	let mut sections = Sections::new(staging.clone());
	let mut multiplex = Multiplex::default();
	let mut clock = ProgramClock::default();
	clock.pcr(Pcr::new(0, 0, 0, std::time::Instant::now()));
	let mut read = Vec::new();
	for (at, packet) in packets.as_chunks::<PACKET_SIZE>().0.iter().enumerate() {
		read.extend(
			sections
				.push(
					packet,
					multiplex.packet(packet),
					(at * PACKET_SIZE) as u64,
					Some(&clock),
				)
				.expect("one section fits the budget"),
		);
	}
	if section[0] != 0xff {
		assert_eq!(read.len(), 1);
		assert_eq!(read[0].data(), section);
	}
	drop((read, sections));
	assert_eq!(staging.usage(), (0, 0));
	true
}

fn run(input: &[u8]) -> bool {
	let mut input = Input(input);
	let (Some([flags, stream_type]), Some(offset), Some(cut)) = (input.array(), input.array(), input.u8()) else {
		return false;
	};
	let bytes = input.0;
	if flags & SECTION != 0 {
		section(flags, bytes, i64::from_le_bytes(offset).into())
	} else if flags & WRITTEN != 0 {
		write(bytes, stream_type, u64::from_le_bytes(offset), cut)
	} else {
		read(bytes, stream_type, i64::from_le_bytes(offset).into(), cut.into())
	}
}

pub fn pes(input: &[u8]) -> bool {
	let (ran, usage) = measure(|| run(input));
	CAP.check(input.len(), usage);
	ran
}

pub(super) fn seeds() -> Vec<Vec<u8>> {
	let seed = |flags: u8, stream_type: u8, offset: i64, cut: u8, bytes: &[u8]| {
		[&[flags, stream_type][..], &offset.to_le_bytes(), &[cut], bytes].concat()
	};
	let stamped = [0x84, 0xc0, 10, 0x31, 0, 7, 0x0b, 0x41, 0x11, 0, 5, 0xbf, 0x21];
	let opus = [opus_es_payload(&[0xfc; 20]), opus_es_payload(&[0xfc; 255])].concat();
	let bounded = [&[0, 0, 1, 0xbd, 1, 0x27][..], &stamped, &opus].concat();
	assert_eq!(
		usize::from(u16::from_be_bytes([bounded[4], bounded[5]])),
		bounded.len() - 6
	);
	let unbounded = [&[0, 0, 1, 0xe0, 0, 0][..], &stamped, &build::picture(400)].concat();
	// ESCR, ES rate, trick mode, copy info, a CRC, and an extension with every field.
	let mut fields = vec![0, 0, 1, 0xe0, 0, 0, 0x80, 0x3f, 60];
	fields.extend([0x04, 0, 4, 0, 4, 1, 0x80, 0, 1, 0, 0x80, 0, 0, 0xf1]);
	fields.extend([0xaa; 16]);
	fields.extend([4, 1, 2, 3, 4, 0x80, 0x80, 0x40, 0, 0x82, 0x80, 0xff]);
	fields.resize(9 + 60, 0xff);
	fields.extend([1, 2, 3]);
	vec![
		seed(0, 6, 90_000, 3, &bounded),
		seed(0, 0x1b, -1, 100, &unbounded),
		seed(0, 0x1b, 1 << 33, 8, &fields),
		seed(0, 5, 1, 1, &[0, 0, 1, 0xbf, 0, 4, 1, 2, 3, 4]),
		seed(SECTION, 0x86, 1_000, 0, &build::cue(900_000, true)),
		seed(SECTION, 0x86, -1_000, 0, &build::cue(900_000, false)),
		seed(SECTION | CUE, 0x86, 5, 0, &build::eit(0x4e, 0, 2_000)),
		seed(WRITTEN, 0x1b, (1 << 33) - 1, 7, &build::picture(1_000)),
		seed(WRITTEN, 3, 0, 8, &opus),
		seed(WRITTEN, 3, 0, 0, &[]),
	]
}
