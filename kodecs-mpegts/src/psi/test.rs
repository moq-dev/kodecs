use std::collections::BTreeMap;

use super::*;

#[test]
fn pmt_encoding_rejects_unrepresentable_lengths() {
	let descriptor = |tag, len| Descriptor {
		tag,
		data: bytes::Bytes::from(vec![0; len]),
	};
	let mut pmt = Pmt {
		program_number: 1,
		pcr_pid: None,
		program_info: vec![descriptor(0x80, 256)],
		streams: Vec::new(),
	};
	let version = crate::packet::VersionNumber::default();
	assert!(encode_pmt(&pmt, version).unwrap_err().to_string().contains("255 bytes"));
	pmt.program_info = vec![descriptor(0x80, 250); 4];
	let section = encode_pmt(&pmt, version).unwrap();
	assert!(crc_ok(&section));
	assert_eq!(section.len(), 1024);
	pmt.program_info.push(descriptor(0x81, 0));
	assert!(
		encode_pmt(&pmt, version)
			.unwrap_err()
			.to_string()
			.contains("1021 bytes")
	);
}

/// The encoder writes the raw stream_type, so a byte no codec claims survives a round trip.
#[test]
fn pmt_encoding_round_trips_unnamed_stream_types() {
	let pmt = Pmt {
		program_number: 9,
		pcr_pid: Some(Pid::new(0x100).unwrap()),
		program_info: Vec::new(),
		streams: vec![Es {
			stream_type: 0x99,
			pid: Pid::new(0x104).unwrap(),
			descriptors: vec![Descriptor {
				tag: 0x05,
				data: bytes::Bytes::from_static(b"TEST"),
			}],
		}],
	};
	let section = encode_pmt(&pmt, crate::packet::VersionNumber::default()).unwrap();
	assert_eq!(Pmt::parse(&section), Some(pmt));
}

#[test]
fn crc_matches_mpeg2() {
	assert_eq!(checksum(b"123456789"), 0x0376_e6e7);
	// The single-program PAT ffmpeg writes: TSID 1, program 1 on PID 0x1000.
	let pat = [
		0x00, 0xb0, 0x0d, 0x00, 0x01, 0xc1, 0x00, 0x00, 0x00, 0x01, 0xf0, 0x00, 0x2a, 0xb1, 0x04, 0xb2,
	];
	assert!(crc_ok(&pat));
	let mut flipped = pat;
	flipped[9] ^= 0x01;
	assert!(!crc_ok(&flipped));
	assert!(!crc_ok(&pat[..3]));
}

/// Fold in one section, as a packet holding it alone does.
fn push(pat: &mut PatAssembler, section: &[u8]) -> Option<PatUpdate> {
	pat.push([section]).ok().unwrap()
}

#[test]
fn pat_waits_for_every_section() {
	let mut pat = PatAssembler::default();
	let first = section(0, 7, 3, 0, 1, &[0x00, 0x01, 0xe1, 0x00]);
	let second = section(0, 7, 3, 1, 1, &[0x00, 0x02, 0xe2, 0x00]);
	assert_eq!(push(&mut pat, &first), None);
	let Some(PatUpdate::Changed(whole)) = push(&mut pat, &second) else {
		panic!("both sections are in");
	};
	assert_eq!(whole.transport_stream_id, 7);
	let numbers: Vec<_> = whole.programs.iter().map(|entry| entry.program_number).collect();
	assert_eq!(numbers, [1, 2]);
	// A repetition of either section repeats the whole table.
	assert_eq!(push(&mut pat, &first), Some(PatUpdate::Repeated));

	// A new version starts over rather than mixing with the old one's sections.
	let next = section(0, 7, 4, 0, 1, &[0x00, 0x03, 0xe3, 0x00]);
	assert_eq!(push(&mut pat, &next), None);
}

#[test]
fn pat_skips_a_table_not_yet_in_force() {
	let mut next = section(0, 1, 0, 0, 0, &[0x00, 0x01, 0xe1, 0x00]);
	next[5] &= !0x01;
	let crc = checksum(&next[..12]);
	next[12..].copy_from_slice(&crc.to_be_bytes());
	assert_eq!(push(&mut PatAssembler::default(), &next), None);
}

/// ISO/IEC 13818-1 2.4.4.4 caps a PAT's section_length at 1021, which 253 entries fill exactly.
#[test]
fn pat_refuses_a_section_past_the_length_limit() {
	let entries = |count| section(0, 1, 0, 0, 0, &[0x00, 0x01, 0xe1, 0x00].repeat(count));
	let longest = entries(253);
	assert_eq!(longest.len(), 1024);
	assert!(matches!(
		push(&mut PatAssembler::default(), &longest),
		Some(PatUpdate::Changed(_))
	));
	assert_eq!(push(&mut PatAssembler::default(), &entries(254)), None);
}

/// Sections that differ under one version are never joined: the table starts over at the new one.
#[test]
fn pat_starts_over_at_a_section_that_differs() {
	let mut pat = PatAssembler::default();
	let part = |number, program| section(0, 1, 0, number, 1, &[0x00, program, 0xe1, 0x00]);
	push(&mut pat, &part(0, 1));
	assert!(matches!(push(&mut pat, &part(1, 2)), Some(PatUpdate::Changed(_))));
	assert_eq!(push(&mut pat, &part(1, 3)), None);
	let Some(PatUpdate::Changed(whole)) = push(&mut pat, &part(0, 1)) else {
		panic!("both sections are in");
	};
	let numbers: Vec<_> = whole.programs.iter().map(|entry| entry.program_number).collect();
	assert_eq!(numbers, [1, 3]);
}

/// The assembler before clones shared their sections: it returned the whole table again for every
/// section of a complete one.
#[derive(Default)]
struct Rebuilding {
	table: Option<(u8, u16, u8)>,
	sections: BTreeMap<u8, Vec<Association>>,
}

impl Rebuilding {
	fn section(&mut self, section: &[u8]) -> Option<Pat> {
		let (version, number, last) = (section[5] >> 1 & 31, section[6], section[7]);
		if section[5] & 1 == 0 || number > last {
			return None;
		}
		let programs = section
			.get(8..section.len().checked_sub(4)?)?
			.as_chunks::<4>()
			.0
			.iter()
			.map(|entry| Association {
				program_number: u16::from_be_bytes([entry[0], entry[1]]),
				pmt_pid: Pid::field([entry[2], entry[3]]),
			})
			.collect();
		let table = (version, u16::from_be_bytes([section[3], section[4]]), last);
		if self.table != Some(table) {
			self.table = Some(table);
			self.sections.clear();
		}
		self.sections.insert(number, programs);
		(self.sections.len() > usize::from(last)).then(|| Pat {
			transport_stream_id: table.1,
			programs: self.sections.values().flatten().copied().collect(),
		})
	}
}

/// A deterministic generator (SplitMix64), so a failing seed replays.
struct Random(u64);

impl Random {
	fn below(&mut self, limit: usize) -> usize {
		self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
		let mut z = self.0;
		z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
		z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
		((z ^ (z >> 31)) % limit as u64) as usize
	}
}

/// Tables of one to four sections, revised under a new version or transport_stream_id, their
/// sections lost, repeated and reordered, and packed several to a packet: each packet reports the
/// table [`Rebuilding`] does, and calls it repeated only when it is the last one reported.
#[test]
fn pat_reports_what_rebuilding_every_repetition_did() {
	let (mut changes, mut repeats) = (0, 0);
	for seed in 0..500 {
		let mut random = Random(seed);
		let (mut pat, mut old) = (PatAssembler::default(), Rebuilding::default());
		let mut reported = None;
		let (mut version, mut stream) = (0, 1);
		for _ in 0..12 {
			match random.below(4) {
				0 => stream += 1,
				_ => version = (version + 1) % 32,
			}
			let last = random.below(4) as u8;
			let table: Vec<_> = (0..=last)
				.map(|number| {
					let body: Vec<u8> = (0..random.below(4))
						.flat_map(|_| [0, random.below(6) as u8, 0xe0, 0x20 + random.below(4) as u8])
						.collect();
					section(PAT_TABLE_ID, stream, version, number, last, &body)
				})
				.collect();
			let mut sent = Vec::new();
			for _ in 0..random.below(5) {
				let mut cycle = table.clone();
				for at in (1..cycle.len()).rev() {
					cycle.swap(at, random.below(at + 1));
				}
				for section in cycle {
					// Lost, sent once, or sent twice.
					sent.extend(std::iter::repeat_n(section, [0, 1, 1, 1, 2][random.below(5)]));
				}
			}
			while !sent.is_empty() {
				let packet: Vec<_> = sent.drain(..(1 + random.below(3)).min(sent.len())).collect();
				let expected = packet
					.iter()
					.fold(None, |whole, section| old.section(section).or(whole));
				let peeked = pat.clone().push(packet.iter().map(Vec::as_slice)).ok().unwrap();
				let update = pat.push(packet.iter().map(Vec::as_slice)).ok().unwrap();
				assert_eq!(peeked, update, "seed {seed}");
				let table = match update {
					Some(PatUpdate::Changed(table)) => {
						changes += 1;
						reported = Some(table.clone());
						Some(table)
					}
					Some(PatUpdate::Repeated) => {
						repeats += 1;
						reported.clone()
					}
					None => None,
				};
				assert_eq!(table, expected, "seed {seed}");
			}
		}
	}
	assert!(
		changes > 1_000 && repeats > 1_000,
		"{changes} changes, {repeats} repeats"
	);
}

#[test]
fn pmt_keeps_unnamed_stream_types_and_descriptors() {
	let body = [
		0xe1, 0x00, // PCR PID 0x100
		0xf0, 0x06, 0x05, 0x04, b'C', b'U', b'E', b'I', // program_info: CUEI registration
		0x2d, 0xe1, 0x01, 0xf0, 0x00, // MPEG-H 3D audio, no descriptors
		0x1b, 0xe1, 0x00, 0xf0, 0x03, 0x0a, 0x01, 0x00, // H.264 with a language descriptor
	];
	let pmt = Pmt::parse(&section(0x02, 9, 0, 0, 0, &body)).unwrap();
	assert_eq!(pmt.program_number, 9);
	assert_eq!(pmt.pcr_pid, Some(Pid::new(0x100).unwrap()));
	assert_eq!(pmt.program_info[0].tag, 0x05);
	assert_eq!(&pmt.program_info[0].data[..], b"CUEI");
	assert_eq!(pmt.streams.len(), 2);
	assert_eq!(pmt.streams[0].stream_type, 0x2d);
	assert_eq!(pmt.streams[1].pid, Pid::new(0x100).unwrap());
	assert_eq!(pmt.streams[1].descriptors[0].tag, 0x0a);
}

/// A PID listed again takes the later entry, in the place of the first.
#[test]
fn pmt_repeated_pid_keeps_the_last_entry() {
	let body = [
		0xe1, 0x00, 0xf0, 0x00, // PCR PID 0x100, no program_info
		0x1b, 0xe1, 0x00, 0xf0, 0x00, // H.264 on 0x100
		0x0f, 0xe1, 0x01, 0xf0, 0x00, // AAC on 0x101
		0x06, 0xe1, 0x00, 0xf0, 0x03, 0x0a, 0x01, 0x00, // private data on 0x100, with a descriptor
	];
	let pmt = Pmt::parse(&section(0x02, 1, 0, 0, 0, &body)).unwrap();
	let streams: Vec<_> = pmt.streams.iter().map(|es| (es.stream_type, es.pid.as_u16())).collect();
	assert_eq!(streams, [(0x06, 0x100), (0x0f, 0x101)]);
	assert_eq!(pmt.streams[0].descriptors[0].tag, 0x0a);
}

/// A PMT section holds at most 1,021 bytes past its length field, as a PAT's does.
#[test]
fn pmt_refuses_a_section_past_the_length_limit() {
	// Whole and with a good CRC, so nothing but its length refuses it.
	let streams = |body: usize| {
		let mut out = vec![0xe1, 0, 0xf0, 0];
		let entries = (body - 4) / 5;
		for pid in 0..entries as u16 - 1 {
			out.extend([0x06, 0xe0 | (pid >> 8) as u8, pid as u8, 0xf0, 0]);
		}
		// The last stream's descriptor takes up what is left.
		let rest = body - out.len() - 5;
		out.extend([0x06, 0xff, 0xf0, 0xf0, rest as u8]);
		if rest > 0 {
			out.extend([0x05, rest as u8 - 2]);
			out.resize(body, 0);
		}
		section(PMT_TABLE_ID, 1, 0, 0, 0, &out)
	};
	let longest = streams(1021 - 9);
	assert_eq!(longest.len(), 1024);
	assert!(Pmt::parse(&longest).is_some());
	for body in [1021 - 8, 4_002] {
		assert_eq!(Pmt::parse(&streams(body)), None);
	}
}

#[test]
fn pmt_refuses_an_overrun() {
	let body = [0xff, 0xff, 0xf0, 0x00, 0x1b, 0xe1, 0x00, 0xf0, 0x09, 0x0a];
	assert_eq!(Pmt::parse(&section(0x02, 1, 0, 0, 0, &body)), None);
	// PCR PID 0x1FFF: no clock.
	let body = [0xff, 0xff, 0xf0, 0x00];
	assert_eq!(Pmt::parse(&section(0x02, 1, 0, 0, 0, &body)).unwrap().pcr_pid, None);
}

#[test]
fn pes_header_reads_timestamps_and_skips_optional_fields() {
	// PTS 0x1_2345_6789 and DTS 90000, then an ES rate field and three stuffing bytes.
	let mut payload = vec![0, 0, 1, 0xe0, 0x00, 0x00, 0x80, 0xd0, 16];
	payload.extend_from_slice(&[0x39, 0x8d, 0x15, 0xcf, 0x13]);
	payload.extend_from_slice(&[0x11, 0x00, 0x05, 0xbf, 0x21]);
	payload.extend_from_slice(&[0x80, 0x00, 0x01, 0xff, 0xff, 0xff]);
	payload.extend_from_slice(b"data");
	let pes = PesStart::parse(&payload).unwrap();
	assert_eq!(pes.stream_id, 0xe0);
	assert_eq!(pes.pts, Some(0x1_2345_6789));
	assert_eq!(pes.dts, Some(90_000));
	assert_eq!(pes.data_len, None);
	assert_eq!(pes.data, b"data");
}

#[test]
fn bounded_pes_length_counts_header_stuffing() {
	// PTS only, one stuffing byte, four payload bytes: 3 + 6 + 4 = 13.
	let mut payload = vec![0, 0, 1, 0xc0, 0x00, 13, 0x80, 0x80, 6];
	payload.extend_from_slice(&[0x21, 0x00, 0x01, 0x00, 0x01, 0xff]);
	payload.extend_from_slice(b"mp2!");
	let pes = PesStart::parse(&payload).unwrap();
	assert_eq!(pes.pts, Some(0));
	assert_eq!(pes.data_len, Some(4));
	assert_eq!(pes.data, b"mp2!");
}

#[test]
fn bounded_pes_length_refuses_a_header_overrun() {
	// The length includes the three fixed bytes and all optional header bytes.
	for packet_len in 1..8 {
		let payload = [0, 0, 1, 0xc0, 0, packet_len, 0x80, 0x80, 5, 0x21, 0, 1, 0, 1];
		assert!(PesStart::parse(&payload).is_err(), "accepted PES length {packet_len}");
	}
}

#[test]
fn bounded_pes_can_have_an_empty_payload() {
	let payload = [0, 0, 1, 0xc0, 0, 8, 0x80, 0x80, 5, 0x21, 0, 1, 0, 1];
	let pes = PesStart::parse(&payload).unwrap();
	assert_eq!(pes.data_len, Some(0));
	assert!(pes.data.is_empty());
}

#[test]
fn pes_without_optional_header() {
	let payload = [0, 0, 1, 0xbf, 0x00, 0x02, 0xaa, 0xbb];
	let pes = PesStart::parse(&payload).unwrap();
	assert_eq!((pes.pts, pes.data_len, pes.data), (None, Some(2), &[0xaa, 0xbb][..]));
}

#[test]
fn not_a_pes_header() {
	assert!(PesStart::parse(&[0xfc, 0x30, 0x11, 0x00, 0x00, 0x00, 0x00]).is_err());
	assert!(PesStart::parse(&[0, 0, 1, 0xe0, 0, 0, 0x80, 0x40, 0]).is_err());
}

/// How long H.222.0 (08/2023) 2.4.2.7 lets a receiver hold a stream, by its Table 2-34 type and the
/// still picture flag of its descriptor.
#[test]
fn a_stream_declares_how_long_a_receiver_holds_it() {
	let hold = |stream_type, descriptors: &[(u8, &[u8])]| {
		let descriptors = descriptors.iter().map(|&(tag, data)| Descriptor {
			tag,
			data: data.to_vec().into(),
		});
		let es = Es {
			stream_type,
			pid: Pid(0x100),
			descriptors: descriptors.collect(),
		};
		es.hold().as_secs()
	};
	// MPEG audio, private sections and PES, ADTS, auxiliary video, MPEG-H audio, and user private.
	for stream_type in [0x03, 0x04, 0x05, 0x06, 0x0f, 0x1e, 0x2d, 0x81, 0xea] {
		assert_eq!(hold(stream_type, &[]), 1, "type {stream_type:#x}");
	}
	// MPEG-4 parts, AVC, HEVC, VVC, EVC and LCEVC, and those built on them.
	for stream_type in [
		0x10, 0x11, 0x12, 0x13, 0x1b, 0x1c, 0x1d, 0x1f, 0x20, 0x23, 0x24, 0x25, 0x26, 0x28, 0x2b, 0x31, 0x33, 0x34,
		0x35, 0x36,
	] {
		assert_eq!(hold(stream_type, &[]), 10, "type {stream_type:#x}");
	}
	// MPEG-1 and MPEG-2 video may hold still pictures whatever its descriptor says.
	for stream_type in [0x01, 0x02, 0x22] {
		assert_eq!(hold(stream_type, &[]), 60, "type {stream_type:#x}");
		assert_eq!(hold(stream_type, &[(2, &[0x1a])]), 60, "type {stream_type:#x}");
	}
	// Each other codec's descriptor: its bytes ahead of the flag, and the flag.
	let vvc: &[u8] = &[0x02, 2, 1, 1, 1, 1, 2, 2, 2, 2, 0x90, 51];
	for (stream_type, tag, before, flag, moving) in [
		(0x1b, 40, &[100, 0, 40][..], 0x80, 10),
		(0x24, 56, &[0; 12], 0x40, 10),
		(0x33, 57, vvc, 0x40, 10),
		(0x35, 58, &[0; 10], 0x02, 10),
		(0x21, 50, &[0; 23], 0x80, 1),
		(0x32, 63, &[&[0x14][..], &[0; 28]].concat(), 0x80, 1),
	] {
		let with = |byte: u8| [before, &[byte]].concat();
		let held = |tag, data: &[u8]| hold(stream_type, &[(tag, data)]);
		assert_eq!(held(tag, &with(flag)), 60, "type {stream_type:#x}");
		assert_eq!(held(tag, &with(!flag)), moving, "type {stream_type:#x} without stills");
		assert_eq!(held(tag, before), moving, "type {stream_type:#x} cut short");
		assert_eq!(
			held(0x05, &with(flag)),
			moving,
			"type {stream_type:#x}, another descriptor"
		);
		// Nor does one codec's descriptor speak for a stream of another.
		assert_eq!(hold(0x06, &[(tag, &with(flag))]), 1, "tag {tag}");
	}
	// An extension descriptor of another kind.
	assert_eq!(hold(0x32, &[(63, &[0xff; 30])]), 1);
}

#[test]
#[cfg_attr(miri, ignore = "exhaustively processes 32 MiB of overlapping prefixes")]
fn crc_matches_every_byte_prefix_at_every_alignment() {
	// Independent MSB-first, byte-at-a-time Annex A recurrence. Slide across
	// a full cache line to cover every alignment of every 8-byte block.
	let mut state = 0x5a17_39cdu32;
	let data: [u8; 1024 + 63] = std::array::from_fn(|_| {
		state ^= state << 13;
		state ^= state >> 17;
		state ^= state << 5;
		state as u8
	});
	for offset in 0..64 {
		let mut expected = u32::MAX;
		let input = &data[offset..offset + 1024];
		assert_eq!(checksum(&input[..0]), expected);
		for (i, &byte) in input.iter().enumerate() {
			expected ^= u32::from(byte) << 24;
			for _ in 0..8 {
				expected = (expected << 1) ^ if expected >> 31 == 1 { 0x04c1_1db7 } else { 0 };
			}
			assert_eq!(checksum(&input[..=i]), expected, "offset {offset}, last byte {i}");
		}
	}
}
