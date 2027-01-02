use super::*;
use crate::psi;
use crate::si::is_complete_section;
#[test]
fn section_validation() {
	// section_length 27 (0x1b) -> 30 bytes total.
	let mut ok = vec![0xfc, 0x30, 0x1b];
	ok.resize(30, 0x00);
	assert!(is_complete_section(&ok));
	// minimal: section_length 0 -> exactly the 3-byte header.
	assert!(is_complete_section(&[0xfc, 0x00, 0x00]));
	// any table_id is accepted (verbatim carriage isn't SCTE-specific).
	assert!(is_complete_section(&[0x00, 0x00, 0x00]));

	// shorter than the 3-byte header.
	assert!(!is_complete_section(&[0xfc, 0x00]));
	// declared section_length (27) does not match the actual length (3).
	assert!(!is_complete_section(&[0xfc, 0x30, 0x1b]));
}

#[test]
fn bounded_pes_length_includes_the_optional_header() {
	for stream_id in [None, Some(0xbd)] {
		let unit = PesUnit {
			pid: Pid(0x101),
			is_video: false,
			keyframe: false,
			pts: 0,
			dts: None,
			stream_id,
		};
		let limit = usize::from(u16::MAX) - 8;
		let mut out = Vec::new();
		pes_packets(&mut out, &unit, &vec![0; limit], false).unwrap();
		out.clear();
		assert!(pes_packets(&mut out, &unit, &vec![0; limit + 1], false).is_err());
		assert!(out.is_empty());
	}
}

/// A PES of `stream_id` with an optional header of `flags` and `fields`, its length right.
fn pes(stream_id: u8, flags: u8, fields: &[u8], payload: &[u8]) -> Vec<u8> {
	let mut pes = vec![0, 0, 1, stream_id];
	pes.extend_from_slice(&((3 + fields.len() + payload.len()) as u16).to_be_bytes());
	pes.extend_from_slice(&[0x84, flags, fields.len() as u8]);
	pes.extend_from_slice(fields);
	pes.extend_from_slice(payload);
	pes
}

#[test]
fn pes_packet_validation() {
	// A PTS of 0x1_2345_6789 behind the '0010' prefix, read back as written.
	let pts = [0x29, 0x8d, 0x15, 0xcf, 0x13];
	let parsed = PesPacket::parse(&pes(0xbd, 0x80, &pts, b"data"), 0x06).unwrap();
	assert_eq!(parsed.pts, Some(0x1_2345_6789));
	assert_eq!(parsed.payload, 14);
	assert_eq!(
		PesPacket::parse(&pes(0xbd, 0x00, &[], b"data"), 0x06).unwrap().pts,
		None
	);
	// private_stream_2 and padding carry no optional header.
	let bare = [0, 0, 1, 0xbf, 0, 2, 0xaa, 0xbb];
	assert_eq!(PesPacket::parse(&bare, 0x06).unwrap().payload, 6);

	// No start code, a length that disagrees, or a header that runs past the packet.
	assert!(PesPacket::parse(&[0, 0, 2, 0xbd, 0, 0], 0x06).is_err());
	let mut long = pes(0xbd, 0x00, &[], b"data");
	long.push(0);
	assert!(PesPacket::parse(&long, 0x06).is_err());
	let mut truncated = pes(0xbd, 0x00, &[], &[]);
	truncated[8] = 4;
	assert!(PesPacket::parse(&truncated, 0x06).is_err());
	// The marker bits, the forbidden PTS_DTS_flags, and fields past the header length.
	let mut marker = pes(0xbd, 0x00, &[], b"data");
	marker[6] = 0x44;
	assert!(PesPacket::parse(&marker, 0x06).is_err());
	assert!(PesPacket::parse(&pes(0xbd, 0x40, &pts, b""), 0x06).is_err());
	assert!(PesPacket::parse(&pes(0xbd, 0xc0, &pts, b""), 0x06).is_err());
	assert!(PesPacket::parse(&pes(0xbd, 0x01, &[0x80, 0, 0], b""), 0x06).is_err());
	// A clock field with the wrong prefix, or a marker bit cleared, PTS and DTS alike.
	let mut prefix = pts;
	prefix[0] = 0x39;
	assert!(PesPacket::parse(&pes(0xbd, 0x80, &prefix, b""), 0x06).is_err());
	let mut marker = pts;
	marker[2] &= !1;
	assert!(PesPacket::parse(&pes(0xbd, 0x80, &marker, b""), 0x06).is_err());
	let mut both = [pts, pts].concat();
	both[0] = 0x39;
	both[5] = 0x19;
	assert!(PesPacket::parse(&pes(0xbd, 0xc0, &both, b""), 0x06).is_ok());
	both[9] &= !1;
	assert!(PesPacket::parse(&pes(0xbd, 0xc0, &both, b""), 0x06).is_err());

	// Only video may leave the length unbounded: its stream IDs, or 0xFD under a video type.
	let unbounded = |stream_id: u8| {
		let mut pes = pes(stream_id, 0x00, &[], b"picture");
		pes[4..6].fill(0);
		pes
	};
	assert!(PesPacket::parse(&unbounded(0xe0), 0x06).is_ok());
	assert!(PesPacket::parse(&unbounded(0xfd), 0xea).is_ok());
	assert!(PesPacket::parse(&unbounded(0xfd), 0x06).is_err());
	assert!(PesPacket::parse(&unbounded(0xbd), 0x06).is_err());
}

#[test]
fn placed_pts_unwraps_near_its_placement() {
	// A PTS just past the 33-bit wrap belongs after a placement just before it.
	let at = (1u64 << 33) - 900;
	assert_eq!(unwrap_pts(900, at), (1u128 << 33) + 900);
	// A PTS a little ahead, and one a little behind, stay where they are.
	let at = 900_000;
	assert_eq!(unwrap_pts(90 * 10_100, at), 90 * 10_100);
	assert_eq!(unwrap_pts(90 * 9_900, at), 90 * 9_900);
}

#[test]
fn packetize_and_parse_every_stuffing_length() {
	use crate::packet::{Payload, discontinuity_indicator, payload, pcr, random_access_indicator};
	for len in 0..=2 * 188 {
		let data = vec![0xab; len];
		let mut wire = Vec::new();
		let unit = PesUnit {
			pid: Pid(100),
			is_video: false,
			keyframe: true,
			pts: (1 << 33) + 5,
			dts: Some((1 << 33) - 4),
			stream_id: None,
		};
		pes_packets(&mut wire, &unit, &data, true).unwrap();
		wire.extend_from_slice(&adaptation_packet(Pid(100), Some(27_000_299)));
		let (packets, []) = wire.as_chunks_mut::<188>() else {
			panic!()
		};
		let mut counters = std::collections::HashMap::from([(Pid(100), 15)]);
		number(packets, &mut counters);
		let (clock, media) = packets.split_last().unwrap();
		assert_eq!(pcr(clock), Some(27_000_299));
		assert_eq!(clock[3] & 15, media.last().unwrap()[3] & 15);
		let mut pes = Vec::new();
		for (index, p) in media.iter().enumerate() {
			assert!(crate::packet::adaptation_valid(p));
			assert_eq!(random_access_indicator(p), index == 0);
			assert_eq!(discontinuity_indicator(p), index == 0);
			assert_eq!(p[3] & 15, (15 + index as u8) & 15);
			let Payload::Bytes(bytes) = payload(p) else { panic!() };
			pes.extend_from_slice(bytes);
		}
		let parsed = PesPacket::parse(&pes, 0x0f).unwrap();
		assert_eq!((parsed.pts, parsed.dts), (Some(5), Some((1 << 33) - 4)));
		assert_eq!(&pes[parsed.payload..], data);
	}
}

#[test]
fn splice_lead_follows_clock_adjustment_and_preserves_bad_crc() {
	let mut section = vec![
		0xfc, 0x30, 22, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xf0, 5, 6, 0xfe, 0, 2, 0xbf, 0x20, 0, 0,
	];
	section.extend_from_slice(&psi::checksum(&section).to_be_bytes());
	assert_eq!(splice_lead(&section, 90_000), Some(Duration::from_secs(1)));
	adjust_splice(&mut section, 45_000);
	assert!(psi::crc_ok(&section));
	assert_eq!(splice_lead(&section, 90_000), Some(Duration::from_millis(1500)));
	section[16] ^= 1;
	let damaged = section.clone();
	adjust_splice(&mut section, 20);
	assert_eq!(section, damaged);
}

#[test]
fn a_splice_command_running_into_the_crc_has_no_lead() {
	// A time_signal declaring 5 bytes with room for 2 ahead of the CRC.
	let mut section = vec![0xfc, 0x30, 17, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xf0, 5, 6, 0xfe, 0];
	section.extend_from_slice(&psi::checksum(&section).to_be_bytes());
	assert!(psi::crc_ok(&section));
	assert_eq!(splice_lead(&section, 0), None);
}

#[test]
fn an_adaptation_packet_without_a_pcr_sets_no_flag() {
	use crate::packet::{adaptation_valid, pcr};
	let bare = adaptation_packet(Pid(0x1234), None);
	assert_eq!(bare[..6], [0x47, 0x12, 0x34, 0x20, 183, 0]);
	assert!(bare[6..].iter().all(|&byte| byte == 0xff));
	assert!(adaptation_valid(&bare));
	assert_eq!(pcr(&bare), None);
	assert_eq!(pcr(&adaptation_packet(Pid(0x1234), Some(0))), Some(0));
}

/// A sealed splice_info_section of `command_type` around `command`.
fn splice(command_type: u8, command: &[u8]) -> Vec<u8> {
	let mut section = vec![0xfc, 0x30, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xf0];
	section.extend([command.len() as u8, command_type]);
	section.extend_from_slice(command);
	section.extend([0, 0]);
	section[2] = (section.len() + 4 - 3) as u8;
	section.extend(psi::checksum(&section).to_be_bytes());
	section
}

/// A `splice_insert` for `components`, each a `component_tag` and its time, if specified.
fn component_splice(components: &[(u8, Option<u32>)]) -> Vec<u8> {
	// Out of network, not program_splice, with a duration, not immediate.
	let mut command = vec![0, 0, 0, 1, 0x7f, 0xaf, components.len() as u8];
	for &(tag, time) in components {
		command.push(tag);
		match time {
			Some(time) => {
				command.push(0xfe);
				command.extend(time.to_be_bytes());
			}
			None => command.push(0x7f),
		}
	}
	command.extend([0xfe, 0, 0, 0, 0, 0, 1, 0, 0]);
	splice(5, &command)
}

#[test]
fn a_component_splice_leads_by_its_earliest_specified_time() {
	let lead = |components: &[_]| splice_lead(&component_splice(components), 90_000);
	let second = |n| Some(Duration::from_secs(n));
	assert_eq!(lead(&[(1, Some(270_000)), (2, Some(180_000))]), second(1));
	// ANSI/SCTE 35 table 14: a splice_time without a time is one byte.
	assert_eq!(lead(&[(1, None), (2, Some(270_000))]), second(2));
	assert_eq!(lead(&[(1, Some(270_000)), (2, None)]), second(2));
	assert_eq!(
		lead(&[(1, None), (2, Some(360_000)), (3, None), (4, Some(270_000))]),
		second(2)
	);
	assert_eq!(lead(&[(1, None), (2, None)]), None);
	assert_eq!(lead(&[]), None);
}

#[test]
fn a_component_splice_running_past_its_command_has_no_lead() {
	// Two components declared, and the second cut short.
	for second in [&[][..], &[2], &[2, 0xfe], &[2, 0xfe, 0, 4, 0]] {
		let command = [&[0, 0, 0, 1, 0x7f, 0xaf, 2, 1, 0xfe, 0, 2, 0xbf, 0x20][..], second].concat();
		assert_eq!(splice_lead(&splice(5, &command), 0), None, "{second:?}");
	}
}

#[test]
fn a_splice_command_may_leave_its_length_unspecified() {
	let mut section = splice(6, &[0xfe, 0, 2, 0xbf, 0x20]);
	section[11] |= 0x0f;
	section[12] = 0xff;
	let body = section.len() - 4;
	let crc = psi::checksum(&section[..body]);
	section[body..].copy_from_slice(&crc.to_be_bytes());
	assert_eq!(splice_lead(&section, 90_000), Some(Duration::from_secs(1)));
}

#[test]
fn a_corrupt_or_unknown_splice_section_has_no_lead() {
	let good = splice(6, &[0xfe, 0, 2, 0xbf, 0x20]);
	assert_eq!(splice_lead(&good, 90_000), Some(Duration::from_secs(1)));
	for at in 0..good.len() {
		let mut damaged = good.clone();
		damaged[at] ^= 1;
		assert_eq!(splice_lead(&damaged, 90_000), None, "byte {at}");
	}
	let mut newer = good;
	newer[3] = 1;
	let body = newer.len() - 4;
	let crc = psi::checksum(&newer[..body]);
	newer[body..].copy_from_slice(&crc.to_be_bytes());
	assert!(psi::crc_ok(&newer));
	assert_eq!(splice_lead(&newer, 90_000), None);
}

/// Seeded and hostile oracle for `PesPacket::parse` (`parse_pes_packet`) against `PesStart::parse`
/// + `whole` + declared payload length.
#[test]
fn pes_packet_parse_matches_oracle_on_seeded_and_hostile_bytes() {
	let mut seed = 0x9988_7766_5544_3322u64;
	let mut next = || {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		seed
	};
	let cases = if cfg!(miri) { 40 } else { 200 };
	for _ in 0..cases {
		let len = (next() % 28) as usize;
		let mut bytes = vec![0u8; len];
		for b in &mut bytes {
			*b = next() as u8;
		}
		if next() % 2 == 0 && bytes.len() >= 6 {
			bytes[0] = 0;
			bytes[1] = 0;
			bytes[2] = 1;
		}
		let stream_type = [0x06u8, 0x0f, 0x1b, 0x24, 0xea][(next() % 5) as usize];
		let got = PesPacket::parse(&bytes, stream_type);
		let exp = (|| -> Result<(Option<u64>, Option<u64>, usize)> {
			let start = crate::psi::PesStart::parse(&bytes)?;
			start.whole(stream_type)?;
			if let Some(declared) = start.data_len
				&& declared != start.data.len()
			{
				return Err(crate::Error::Malformed("mismatch".into()));
			}
			Ok((start.pts, start.dts, start.header.len()))
		})();
		assert_eq!(
			got.is_ok(),
			exp.is_ok(),
			"stream_type={stream_type:#x} bytes={bytes:02x?}"
		);
		if let (Ok(g), Ok(e)) = (got, exp) {
			assert_eq!((g.pts, g.dts, g.payload), e);
		}
	}
}
