use super::*;
use crate::psi;

#[test]
fn filter_sdt_across_sections_and_keep_service_scope() {
	let section = |number: u8, service: u8| {
		Bytes::from(psi::section(
			0x42,
			77,
			3,
			number,
			1,
			&[0, 5, 0xff, 0, service, 0xff, 0x80, 3, 0x48, 1, service],
		))
	};
	let sections = [section(0, 1), section(1, 2)];
	let chosen = sdt_service(&sections, 2).unwrap();
	assert!(psi::crc_ok(&chosen));
	assert!(is_complete_section(&chosen));
	assert_eq!(&chosen[6..8], &[0, 0]);
	assert_eq!(&chosen[11..19], &[0, 2, 0xff, 0x80, 3, 0x48, 1, 2]);
	assert!(sdt_service(&sections, 3).is_none());
	let other = |net| psi::section(0x46, 77, 3, 0, 0, &[0, net, 0xff]);
	assert_ne!(identity(&other(3)), identity(&other(4)));
}

/// Oracle test for `sdt_service` (`sdt_rebuild`) across multi-entry and hostile sections.
#[test]
fn sdt_service_matches_oracle_on_seeded_and_hostile_sections() {
	let mut body = vec![0x00, 0x09, 0xff];
	for svc in 1u16..=6 {
		let desc = vec![0x48, svc as u8, 0x01, svc as u8];
		let len = desc.len() as u16;
		body.extend_from_slice(&svc.to_be_bytes());
		body.push(0xff);
		body.extend_from_slice(&(0x8000 | len).to_be_bytes());
		body.extend_from_slice(&desc);
	}
	let full = Bytes::from(psi::section(0x42, 0x1234, 5, 2, 4, &body));
	for svc in 1u16..=6 {
		let rebuilt = sdt_service([&full], svc).unwrap();
		assert!(psi::crc_ok(&rebuilt));
		assert!(is_complete_section(&rebuilt));
		assert_eq!(rebuilt[0], 0x42);
		assert_eq!(&rebuilt[3..5], &0x1234u16.to_be_bytes());
		assert_eq!(&rebuilt[6..8], &[0, 0]);
		assert_eq!(&rebuilt[8..11], &[0x00, 0x09, 0xff]);
		assert_eq!(u16::from_be_bytes([rebuilt[11], rebuilt[12]]), svc);
	}
	// Hostile truncated or overrun descriptor length must return None without panicking.
	for bad in [
		Bytes::from_static(&[]),
		Bytes::from_static(&[0x42; 10]),
		Bytes::from_static(&[
			0x42, 0xb0, 0x0d, 0, 1, 0xc1, 0, 0, 0, 1, 0xff, 0, 1, 0xff, 0x8f, 0xff, 0, 0, 0, 0,
		]),
	] {
		assert!(sdt_service([&bad], 1).is_none());
	}
}
