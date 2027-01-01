use super::*;

use crate::syntax::{Level, NaluHeader, NaluType, PpsBuilder, Profile, SliceHeaderBuilder, SliceType, SpsBuilder};

const IDR: NaluHeader = NaluHeader {
	ref_idc: 3,
	type_: NaluType::SliceIdr,
};

fn sps() -> Sps {
	SpsBuilder::new(Profile::High, Level::L3)
		.resolution(64, 64)
		.build()
		.unwrap()
}

fn pps(sps: &Sps) -> Pps {
	PpsBuilder::new(sps).transform_8x8_mode(true).build().unwrap()
}

/// The NAL unit `write` appends, without its start code.
fn nal(write: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
	let mut out = Vec::new();
	write(&mut out);
	out.split_off(4)
}

fn slice(sps: &Sps, pps: &Pps) -> Vec<u8> {
	let header = SliceHeaderBuilder::new(sps, pps, SliceType::I)
		.idr_pic_id(0)
		.build(IDR)
		.unwrap();
	nal(|out| {
		header.write(IDR, sps, pps, out).unwrap();
		out.push(0x80);
	})
}

fn stored(unit: Result<Unit<'_>, Error>) -> Option<u8> {
	match unit {
		Ok(Unit::Sps { sps, .. }) => Some(sps.id),
		Ok(Unit::Pps { pps, .. }) => Some(pps.id),
		_ => None,
	}
}

fn active() -> (Parser, Sps, Pps) {
	let (sps, mut parser) = (sps(), Parser::new(1 << 20));
	let pps = pps(&sps);
	let raw = nal(|out| sps.write(3, out).unwrap());
	assert_eq!(stored(parser.parse(&raw)), Some(0));
	let raw = nal(|out| pps.write(3, out).unwrap());
	assert_eq!(stored(parser.parse(&raw)), Some(0));
	(parser, sps, pps)
}

fn raw<'a>(unit: &'a Unit<'a>) -> &'a [u8] {
	match *unit {
		Unit::Sps { raw, .. }
		| Unit::Pps { raw, .. }
		| Unit::Slice { raw, .. }
		| Unit::Unsupported { raw, .. }
		| Unit::Other { raw, .. } => raw,
	}
}

#[test]
fn clone_parses_on_its_own() {
	let (mut parser, sps, pps) = active();
	let mut clone = parser.clone();
	assert!(Arc::ptr_eq(parser.sps(0).unwrap(), clone.sps(0).unwrap()));
	let written = nal(|out| sps.write(3, out).unwrap());
	assert!(clone.parse(&written[..6]).is_err());
	assert_eq!(clone.parse(&slice(&sps, &pps)), Err(Error::Missing));
	assert!(matches!(parser.parse(&slice(&sps, &pps)), Ok(Unit::Slice { .. })));
}

#[test]
fn failed_parameter_set_replaces_its_id() {
	let (mut parser, sps, pps) = active();
	let written = nal(|out| sps.write(3, out).unwrap());
	assert!(parser.parse(&written[..6]).is_err());
	assert!(parser.sps(0).is_none());
	assert_eq!(parser.max_nal_bytes(), 1 << 20);
	assert_eq!(parser.parse(&slice(&sps, &pps)), Err(Error::Missing));
	assert_eq!(parser.pps(0).map(|p| &**p), Some(&pps));
	assert_eq!(stored(parser.parse(&written)), Some(0));
	assert!(matches!(parser.parse(&slice(&sps, &pps)), Ok(Unit::Slice { .. })));

	let mut damaged = nal(|out| pps.write(3, out).unwrap());
	damaged.truncate(3);
	assert_eq!(stored(parser.parse(&nal(|out| pps.write(3, out).unwrap()))), Some(0));
	assert!(parser.parse(&damaged).is_err());
	assert!(parser.pps(0).is_none());
	assert_eq!(parser.parse(&slice(&sps, &pps)), Err(Error::Missing));
}

#[test]
fn units_borrow_their_bytes() {
	let (_, sps, pps) = active();
	let units = [
		nal(|out| sps.write(3, out).unwrap()),
		nal(|out| pps.write(3, out).unwrap()),
		slice(&sps, &pps),
		vec![0x70 | NaluType::SliceExt.value(), 0x12, 0x80],
		vec![NaluType::SliceDpc.value(), 0x80],
		vec![NaluType::Sei.value(), 5, 0x80],
		vec![NaluType::SeqEnd.value()],
	];
	let stream: Vec<u8> = units
		.iter()
		.flat_map(|unit| [&[0, 0, 0, 1][..], unit, &[0, 0, 0]].concat())
		.collect();
	let mut parser = Parser::new(1 << 20);
	let mut rest = &stream[..];
	for expected in &units {
		let unit = parser.next(&mut rest).unwrap().unwrap();
		assert_eq!(raw(&unit), expected.as_slice());
	}
	assert_eq!(parser.next(&mut rest), Ok(None));
}

#[test]
fn framed_slice_is_charged_its_raw_size() {
	let mut parser = Parser::new(1 << 24);
	let low = SpsBuilder::new(Profile::High, Level::L1)
		.resolution(64, 64)
		.build()
		.unwrap();
	let pps = PpsBuilder::new(&low).build().unwrap();
	assert_eq!(stored(parser.parse(&nal(|out| low.write(3, out).unwrap()))), Some(0));
	assert_eq!(stored(parser.parse(&nal(|out| pps.write(3, out).unwrap()))), Some(0));
	let written = slice(&low, &pps);
	let nal = Nalu::new(&written, usize::MAX).unwrap();
	assert!(matches!(
		parser.parse_unit(nal, low.limits.max_nal_bytes),
		Ok(Unit::Slice { .. })
	));
	let nal = Nalu::new(&written, usize::MAX).unwrap();
	assert_eq!(parser.parse_unit(nal, low.limits.max_nal_bytes + 1), Err(Error::Budget));
}

/// A PPS the replacing SPS can't read is kept for the sequence it was sent for: its slices
/// fail until that sequence returns, without the PPS sent again.
#[test]
fn a_pps_waits_for_an_sps_that_reads_it() {
	let (mut parser, sps, mut pps) = active();
	// Two 8x8 lists in 4:2:0, which 4:4:4 reads as six.
	pps.scaling = Some(crate::syntax::Matrix {
		lists_4x4: vec![16; 96],
		lists_8x8: vec![16; 128],
	});
	assert_eq!(stored(parser.parse(&nal(|out| pps.write(3, out).unwrap()))), Some(0));

	let mut full = SpsBuilder::new(Profile::High444P, Level::L3)
		.resolution(64, 64)
		.build()
		.unwrap();
	full.chroma_format_idc = 3;
	assert_eq!(stored(parser.parse(&nal(|out| full.write(3, out).unwrap()))), Some(0));
	assert!(parser.pps(0).is_none());
	assert_eq!(parser.parse(&slice(&sps, &pps)), Err(Error::Missing));

	assert_eq!(stored(parser.parse(&nal(|out| sps.write(3, out).unwrap()))), Some(0));
	assert_eq!(parser.pps(0).map(|p| &**p), Some(&pps));
	assert!(matches!(parser.parse(&slice(&sps, &pps)), Ok(Unit::Slice { .. })));
}

#[test]
fn replacing_a_pps_updates_the_cached_arc() {
	let (mut parser, sps, first) = active();
	let second = PpsBuilder::new(&sps).transform_8x8_mode(false).build().unwrap();
	assert_ne!(first, second);
	let raw = nal(|out| second.write(3, out).unwrap());
	let Unit::Pps { pps, .. } = parser.parse(&raw).unwrap() else {
		panic!("the replacement PPS parses");
	};
	assert_eq!(&*pps, &second);
	assert!(Arc::ptr_eq(parser.pps(second.id).unwrap(), &pps));
	assert!(!parser.pps(second.id).unwrap().transform_8x8_mode);
}

#[test]
fn repeating_an_sps_starts_a_new_cached_generation() {
	let (mut parser, sps, _) = active();
	let prior = parser.sps(sps.id).unwrap().clone();
	let raw = nal(|out| sps.write(3, out).unwrap());
	let Unit::Sps { sps: current, .. } = parser.parse(&raw).unwrap() else {
		panic!("the repeated SPS parses");
	};
	assert!(!Arc::ptr_eq(&prior, &current));
	assert!(Arc::ptr_eq(parser.sps(sps.id).unwrap(), &current));
}

#[test]
fn escaped_slice_stop_bit_bounds_every_entry_point() {
	let mut parser = Parser::new(1 << 20);
	for (raw, expected) in [
		(&[0x01][..], Error::NoStopBit),
		(&[0x45, 0xb8], Error::Eof),
		(&[0x01, 0x84, 0x80], Error::Eof),
		// The second 03 is literal, so it contains a stop bit.
		(&[0x41, 0, 0, 3, 3], Error::Eof),
	] {
		// Escaped cabac_zero_words beyond the header prefix cannot supply a stop bit.
		let mut padded = raw.to_vec();
		padded.extend_from_slice(&[0, 0, 3].repeat(1400));
		for bytes in [raw, &padded] {
			let unit = Nalu::new(bytes, parser.max_nal_bytes()).unwrap();
			assert_eq!(parser.parse(bytes), Err(expected));
			assert_eq!(parser.parse_unit(unit, bytes.len()), Err(expected));
			let stream = [&[0, 0, 1][..], bytes].concat();
			assert_eq!(parser.next(&mut stream.as_slice()), Err(expected));
		}
	}
}

/// 7.4.1 forbids 00 00 00 after the stop bit too, so a cut header there is damage and not just an early end.
#[test]
fn forbidden_slice_padding_is_damage() {
	let (mut parser, sps, pps) = active();
	let whole = slice(&sps, &pps);
	for (padding, expected) in [
		(&[][..], Error::Eof),
		(&[0, 0, 3], Error::Eof),
		(&[0, 0, 3, 0, 0, 3], Error::Eof),
		(&[0, 0, 0, 3], Error::Range),
		(&[0, 0, 3, 0, 0, 0, 3], Error::Range),
	] {
		let cut = [&[0x01, 0x84, 0x80][..], padding].concat();
		assert_eq!(parser.parse(&cut), Err(expected), "{padding:x?}");
		// The header before the damage still reads, as with any in the slice data.
		let whole = [&whole[..], padding].concat();
		assert!(matches!(parser.parse(&whole), Ok(Unit::Slice { .. })), "{padding:x?}");
	}
}

#[test]
fn one_slice_data_bit_before_stop_is_enough() {
	let mut parser = Parser::new(200_000);
	parser.parse(&[0x67, 66, 0, 40, 0xda, 0x79]).unwrap();
	parser.parse(&[0x68, 0xce, 0x38, 0x80]).unwrap();
	// The 13-bit header ends in slice_qp_delta. Move the stop bit past a single zero.
	assert_eq!(parser.parse(&[0x65, 0xb8, 0x4c]), Err(Error::Eof));
	assert!(matches!(parser.parse(&[0x65, 0xb8, 0x4a]), Ok(Unit::Slice { .. })));
}

#[test]
fn a_large_slice_prefix_may_end_in_zero() {
	let (mut parser, sps, pps) = active();
	let mut raw = slice(&sps, &pps);
	raw.extend(std::iter::repeat_n(0, 4096));
	raw.push(0x80);
	let expected = match parser.parse(&slice(&sps, &pps)).unwrap() {
		Unit::Slice { header, .. } => header,
		other => panic!("the reference slice parses: {other:?}"),
	};
	let Unit::Slice { header, .. } = parser.parse(&raw).unwrap() else {
		panic!("the large slice parses");
	};
	assert_eq!(header, expected);
}
