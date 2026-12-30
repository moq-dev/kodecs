use super::*;
use crate::syntax::{PpsBuilder, Profile, SliceHeaderBuilder, SpsBuilder};

/// Give each reference two counts and each non-reference the count just before the
/// reference with the same frame_num. Check both the count and immediate output.
fn wrapping_gaps(order: PicOrderCnt) {
	let mut sps = SpsBuilder::new(Profile::Main, Level::L1)
		.resolution(16, 16)
		.pic_order_cnt(order)
		.build()
		.unwrap();
	sps.gaps_in_frame_num_allowed = true;
	let sps = Arc::new(sps);
	let pps = PpsBuilder::new(&sps).build().unwrap();
	let mut decoder = Decoder::with_config(Config {
		reorder: Some(0),
		..Config::default()
	});
	let mut picture = |frame_num, reference: bool, poc| {
		let idr = poc == 0;
		let nal = NaluHeader {
			ref_idc: reference.into(),
			type_: if idr { NaluType::SliceIdr } else { NaluType::Slice },
		};
		let mut header = SliceHeaderBuilder::new(&sps, &pps, SliceType::I).frame_num(frame_num);
		if idr {
			header = header.idr_pic_id(0);
		}
		let header = header.build(nal).unwrap();
		decoder.start(nal, &header, &sps, poc, false).unwrap();
		let building = decoder.building.take().unwrap();
		assert_eq!(building.poc, poc as i64);
		decoder.store(building, true).unwrap();
		assert_eq!(decoder.next_picture().unwrap().tag(), poc);
	};

	picture(0, true, 0);
	picture(1, true, 2);
	// A repeated reference number signals a full gap on recovery: infer 2..=15, 0.
	picture(1, true, 34);
	// A non-reference can trigger the same gap. The next reference shares its number.
	picture(1, false, 65);
	picture(1, true, 66);
	// A non-reference precedes a gap across zero, then one that starts at zero
	// after the non-reference has already counted the wrap.
	picture(14, true, 92);
	picture(15, false, 93);
	picture(1, true, 98);
	picture(15, true, 126);
	picture(0, false, 127);
	picture(3, true, 134);
}

#[test]
fn wrapping_gap_decode() {
	wrapping_gaps(PicOrderCnt::Decode);
}

#[test]
fn wrapping_gap_cycle() {
	wrapping_gaps(PicOrderCnt::Cycle {
		delta_always_zero: true,
		offset_for_non_ref_pic: 1,
		offset_for_top_to_bottom_field: 0,
		offset_for_ref_frame: vec![2],
	});
}

#[test]
fn count_reconstructed_macroblocks_while_receiving_a_slice() {
	let mut decoder = Decoder::new();
	let bytes = include_bytes!("../../../tests/data/bframes_64x64_pattern_30f.h264");
	let mut stream = bytes.as_slice();
	let mut partial = false;
	while let Some(nal) = crate::split_annex_b(&mut stream, bytes.len()).unwrap() {
		let mut unit = decoder.unit(0);
		let mut count = 0;
		for fragment in nal.chunks(64) {
			unit.push(fragment).unwrap();
			let now = unit.macroblocks_decoded();
			assert!(now >= count);
			partial |= (1..16).contains(&now);
			count = now;
		}
		if nal[0] & 31 == 5 {
			assert_eq!(count, 16);
			unit.finish().unwrap();
			assert!(partial);
			return;
		}
		assert_eq!(count, 0);
		unit.finish().unwrap();
	}
	panic!("fixture lacks an IDR");
}
