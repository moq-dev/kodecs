use super::*;
use crate::syntax::bits::BitReader;
use crate::{Marking, NaluType};

#[test]
fn exp_golomb_round_trips() {
	let unsigned = [0, 1, 2, 3, 7, 8, 255, 65535, u32::MAX - 1];
	let signed = [0, 1, -1, 2, -2, 127, -128, i32::MAX, i32::MIN + 1];
	let mut w = BitWriter::default();
	for v in unsigned {
		w.ue(v).unwrap();
	}
	for v in signed {
		w.se(v).unwrap();
	}
	let bytes = w.trailing().unwrap();
	let mut r = BitReader::rbsp(&bytes).unwrap();
	for v in unsigned {
		assert_eq!(r.read_ue(), Ok(v));
	}
	for v in signed {
		assert_eq!(r.read_se(), Ok(v));
	}
	assert!(!r.more_data());
}

/// A small fixed vector catches changes in the generated bit accumulator and
/// the signed and unsigned Exp-Golomb mappings independently of the parser.
#[test]
fn writer_known_vector() {
	let mut w = BitWriter::default();
	w.ue(0).unwrap();
	w.ue(1).unwrap();
	w.se(-1).unwrap();
	assert_eq!(w.trailing().unwrap(), [0xa7]);
}

#[cfg(feature = "encode")]
#[test]
fn nal_known_escape_vector() {
	let mut out = Vec::new();
	nal(
		NaluHeader {
			ref_idc: 3,
			type_: NaluType::Sps,
		},
		&[0, 0, 1, 2],
		&mut out,
	)
	.unwrap();
	assert_eq!(out, [0, 0, 0, 1, 0x67, 0, 0, 3, 1, 2]);
}

/// Any mix of writes, appended at any alignment, gives the bits it would one at a time.
#[cfg(feature = "encode")]
#[test]
fn writes_match_single_bits() {
	let mut rng = crate::rng::Rng::new(5);
	for _ in 0..500 {
		let (mut all, mut want) = (BitWriter::default(), Vec::new());
		for _ in 0..rng.below(4) {
			let (mut w, start) = (BitWriter::default(), want.len());
			let mut push = |n: u32, value: u64| want.extend((0..n).rev().map(|i| value >> i & 1 == 1));
			for _ in 0..rng.below(40) {
				let n = rng.below(33) as u32;
				let value = (rng.next() as u32).checked_shr(32 - n).unwrap_or(0);
				match rng.below(4) {
					0 => {
						w.bit(value & 1 == 1);
						push(1, (value & 1).into());
					}
					1 => {
						w.byte(value as u8);
						push(8, (value as u8).into());
					}
					2 if value < u32::MAX => {
						w.ue(value).unwrap();
						push((value + 1).ilog2(), 0);
						push((value + 1).ilog2() + 1, (value + 1).into());
					}
					_ => {
						w.bits(n, value).unwrap();
						push(n, value.into());
					}
				}
			}
			assert_eq!(w.len(), want.len() - start);
			all.append(&w);
			assert_eq!((all.len(), all.byte_aligned()), (want.len(), want.len() % 8 == 0));
		}
		want.push(true);
		want.resize(want.len().next_multiple_of(8), false);
		let bits = |byte: u8| (0..8).rev().map(move |i| byte >> i & 1 == 1);
		assert!(all.trailing().unwrap().into_iter().flat_map(bits).eq(want));
	}
}

#[test]
fn refuses_what_the_reader_cannot_read() {
	let mut w = BitWriter::default();
	assert_eq!(w.ue(u32::MAX), Err(Error::Range));
	assert_eq!(w.se(i32::MIN), Err(Error::Range));
	assert_eq!(w.bits(3, 8), Err(Error::Range));
	assert_eq!(w.bits(32, u32::MAX), Ok(()));
}

/// The encoder's usual stream: an IDR and a P slice of a cropped 1080p Main profile SPS.
#[test]
fn builds_parameter_sets_and_slices() {
	let sps = SpsBuilder::new(Profile::Main, Level::L4)
		.resolution(1920, 1080)
		.log2_max_frame_num(8)
		.pic_order_cnt(PicOrderCnt::Lsb { log2_max_lsb: 9 })
		.build()
		.unwrap();
	assert_eq!((sps.width_mbs, sps.height_mbs), (120, 68));
	assert_eq!(sps.crop.map(|c| c.bottom), Some(8));
	let pps = PpsBuilder::new(&sps)
		.entropy_coding_mode(true)
		.deblocking_filter_control_present(true)
		.build()
		.unwrap();
	let idr = NaluHeader {
		ref_idc: 3,
		type_: NaluType::SliceIdr,
	};
	let header = SliceHeaderBuilder::new(&sps, &pps, SliceType::I)
		.idr_pic_id(1)
		.build(idr)
		.unwrap();
	assert_eq!(header.marking, Some(Marking::Idr(false, false)));
	let p = NaluHeader {
		ref_idc: 1,
		type_: NaluType::Slice,
	};
	let header = SliceHeaderBuilder::new(&sps, &pps, SliceType::P)
		.frame_num(1)
		.pic_order_cnt_lsb(2)
		.build(p)
		.unwrap();

	let mut out = Vec::new();
	let padding = header.write(p, &sps, &pps, &mut out).unwrap();
	assert_eq!(&out[..5], &[0, 0, 0, 1, 0x21]);
	// The header's own bits, without the NAL header byte, end `padding` bits before the end.
	assert_eq!((out.len() - 4) * 8 - usize::from(padding), header.header_bit_size);
}

/// An `Unknown` holding a named value writes the syntax of that variant.
#[test]
fn unknown_holding_a_named_value() {
	let sps = SpsBuilder::new(Profile::High, Level::L4)
		.resolution(64, 64)
		.build()
		.unwrap();
	let mut hand = sps.clone();
	hand.profile = Profile::Unknown(100);
	hand.level = Level::Unknown(40);
	let mut out = Vec::new();
	hand.write(3, &mut out).unwrap();
	assert_eq!(Sps::parse(&out[4..], 1 << 20), Ok(sps.clone()));
	assert_eq!(Limits::new(hand.profile, false, hand.level), Ok(sps.limits));
	let selected = crate::MainLevel::lowest(64, 64, 30, 1, None, Some(hand.level)).unwrap();
	assert_eq!(selected.level, Level::L4);
}

#[test]
fn builders_refuse_invalid_values() {
	// Without a resolution.
	assert_eq!(SpsBuilder::new(Profile::Main, Level::L4).build(), Err(Error::Range));
	assert_eq!(
		SpsBuilder::new(Profile::Main, Level::L4).resolution(641, 480).build(),
		Err(Error::Range)
	);
	// The parser takes a level Table A-1 lacks under level 6.2's limits, which a decoder refuses.
	let unknown = SpsBuilder::new(Profile::Main, Level::Unknown(7))
		.resolution(640, 480)
		.build()
		.unwrap();
	assert_eq!(unknown.limits, Limits::new(Profile::Main, false, Level::L6_2).unwrap());
	assert_eq!(unknown.check_decoder_scope(), Err(Error::Range));
	// Sizes whose macroblock count times 16 overflows, and QPs whose offsets do.
	let huge = SpsBuilder::new(Profile::Main, Level::L4).resolution(u32::MAX - 1, 1080);
	assert!(huge.build().is_err());
	let sps = SpsBuilder::new(Profile::Baseline, Level::L3)
		.resolution(640, 480)
		.build()
		.unwrap();
	assert_eq!(PpsBuilder::new(&sps).pic_init_qp(52).build(), Err(Error::Range));
	assert_eq!(PpsBuilder::new(&sps).pic_init_qp(i32::MIN).build(), Err(Error::Range));
	let pps = PpsBuilder::new(&sps).build().unwrap();
	// An IDR without its idr_pic_id.
	let idr = NaluHeader {
		ref_idc: 3,
		type_: NaluType::SliceIdr,
	};
	assert_eq!(
		SliceHeaderBuilder::new(&sps, &pps, SliceType::I).build(idr),
		Err(Error::Range)
	);
	// frame_num past MaxFrameNum.
	let p = NaluHeader {
		ref_idc: 1,
		type_: NaluType::Slice,
	};
	let header = SliceHeaderBuilder::new(&sps, &pps, SliceType::P).frame_num(16);
	assert_eq!(header.build(p), Err(Error::Range));
}

#[test]
fn crop_combines_visible_offsets_and_macroblock_padding() {
	let builder = SpsBuilder::new(Profile::Main, Level::L3).resolution(190, 110);
	let crop = Crop {
		left: 4,
		right: 20,
		top: 2,
		bottom: 10,
	};
	let sps = builder.clone().crop(crop).build().unwrap();
	assert_eq!((sps.width_mbs, sps.height_mbs), (12, 7));
	assert_eq!(
		sps.crop,
		Some(Crop {
			right: 22,
			bottom: 12,
			..crop
		})
	);
	let mut bytes = Vec::new();
	sps.write(3, &mut bytes).unwrap();
	assert_eq!(Sps::parse(&bytes[4..], bytes.len()).unwrap(), sps);

	for invalid in [
		Crop { left: 1, ..crop },
		Crop { right: 186, ..crop },
		Crop { bottom: 108, ..crop },
		Crop {
			right: u32::MAX,
			..crop
		},
		Crop {
			top: u32::MAX - 1,
			..crop
		},
	] {
		assert!(builder.clone().crop(invalid).build().is_err());
	}
}
