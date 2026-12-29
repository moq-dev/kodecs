use super::*;
use crate::syntax::{Level, Profile, SliceHeaderBuilder, SliceType, SpsBuilder};
use crate::{Marking, Mmco, NaluType, PicOrderCnt};

#[test]
fn a_frame_number_gap_after_mmco5_keeps_the_wrap_offset() {
	let sps = SpsBuilder::new(Profile::Main, Level::L3)
		.resolution(64, 64)
		.pic_order_cnt(PicOrderCnt::Decode)
		.build()
		.unwrap();
	let pps = crate::syntax::PpsBuilder::new(&sps).build().unwrap();
	let idr = NaluHeader {
		ref_idc: 3,
		type_: NaluType::SliceIdr,
	};
	let p = NaluHeader {
		ref_idc: 3,
		type_: NaluType::Slice,
	};
	let idr_header = SliceHeaderBuilder::new(&sps, &pps, SliceType::I)
		.idr_pic_id(0)
		.build(idr)
		.unwrap();
	let mut tracker = PocTracker::default();
	let (_, update) = tracker.derive(idr, &idr_header, &sps).unwrap();
	tracker.commit(update);

	let mut reset_header = SliceHeaderBuilder::new(&sps, &pps, SliceType::P)
		.frame_num(1)
		.build(p)
		.unwrap();
	reset_header.marking = Some(Marking::Adaptive(vec![Mmco::ForgetAll]));
	let (_, update) = tracker.derive(p, &reset_header, &sps).unwrap();
	tracker.commit(update);

	tracker.advance_gap(15, 0);
	let wrapped = SliceHeaderBuilder::new(&sps, &pps, SliceType::P)
		.frame_num(0)
		.build(p)
		.unwrap();
	assert_eq!(tracker.derive(p, &wrapped, &sps).unwrap().0.pic_order_cnt, 32);
}

#[test]
fn poc_type_zero_wraps_and_type_one_cycles() {
	let sps0 = SpsBuilder::new(Profile::Main, Level::L3)
		.resolution(64, 64)
		.pic_order_cnt(PicOrderCnt::Lsb { log2_max_lsb: 4 })
		.build()
		.unwrap();
	let pps0 = crate::syntax::PpsBuilder::new(&sps0).build().unwrap();
	let p = NaluHeader {
		ref_idc: 1,
		type_: NaluType::Slice,
	};
	let idr = NaluHeader {
		ref_idc: 3,
		type_: NaluType::SliceIdr,
	};
	// An IDR predicts from an MSB and LSB of 0, then wraps like any other picture (8.2.1.1).
	let mut tracker = PocTracker::default();
	for (lsb, want) in [(15, -1), (0, 0)] {
		let header = SliceHeaderBuilder::new(&sps0, &pps0, SliceType::I)
			.pic_order_cnt_lsb(lsb)
			.idr_pic_id(0)
			.build(idr)
			.unwrap();
		let (out, update) = tracker.derive(idr, &header, &sps0).unwrap();
		assert_eq!(out.pic_order_cnt, want);
		tracker.commit(update);
	}
	for (frame_num, lsb, want) in [(1, 8, 8), (2, 15, 15), (3, 0, 16), (4, 15, 15)] {
		let header = SliceHeaderBuilder::new(&sps0, &pps0, SliceType::P)
			.frame_num(frame_num)
			.pic_order_cnt_lsb(lsb)
			.build(p)
			.unwrap();
		let (out, update) = tracker.derive(p, &header, &sps0).unwrap();
		assert_eq!(out.pic_order_cnt, want);
		tracker.commit(update);
	}

	let sps1 = SpsBuilder::new(Profile::Main, Level::L3)
		.resolution(64, 64)
		.pic_order_cnt(PicOrderCnt::Cycle {
			delta_always_zero: true,
			offset_for_non_ref_pic: 0,
			offset_for_top_to_bottom_field: 2,
			offset_for_ref_frame: vec![2, 3],
		})
		.build()
		.unwrap();
	let pps1 = crate::syntax::PpsBuilder::new(&sps1).build().unwrap();
	let header = SliceHeaderBuilder::new(&sps1, &pps1, SliceType::P)
		.frame_num(2)
		.build(p)
		.unwrap();
	let out = PocTracker::default().derive(p, &header, &sps1).unwrap().0;
	assert_eq!((out.top_field_order_cnt, out.bottom_field_order_cnt), (5, 7));
}
