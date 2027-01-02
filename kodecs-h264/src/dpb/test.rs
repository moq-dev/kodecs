use std::panic::{RefUnwindSafe, UnwindSafe};
use std::sync::Arc;

use super::*;
use crate::syntax::{
	Mmco, NaluHeader, NaluType, PicOrderCnt, PpsBuilder, Restriction, SliceHeaderBuilder, SpsBuilder, Vui,
};

mod model;

/// Room for four frames, all references, that go out as they are stored.
const LIMITS: Limits = Limits {
	size: 4,
	references: 4,
	reorder: 0,
	max_frame_num: 16,
	lsb: true,
};

fn empty(limits: Limits) -> Dpb<u32> {
	let mut dpb = Dpb::new(Late::Refuse);
	dpb.configure(&limits);
	dpb
}

/// Decoded short-term references numbered `nums`, already output. Each handle is its number.
fn references(nums: &[u32]) -> Dpb<u32> {
	let mut dpb = empty(LIMITS);
	for (&frame_num, poc) in nums.iter().zip(0..) {
		let mut out = Vec::new();
		dpb.store(picture(frame_num, poc, Mark::Short), Some(frame_num), &mut out)
			.unwrap();
		assert_eq!(out, [frame_num]);
	}
	dpb
}

fn picture(frame_num: u32, poc: i32, mark: Mark) -> Picture {
	Picture { frame_num, poc, mark }
}

fn sps() -> Sps {
	SpsBuilder::new(crate::Profile::Main, crate::Level::L3)
		.resolution(320, 240)
		.build()
		.unwrap()
}

/// A slice of the picture `frame_num` with `active` entries in each list it uses.
fn header(slice_type: SliceType, frame_num: u32, active: [u8; 2]) -> SliceHeader {
	let sps = sps();
	let pps = PpsBuilder::new(&sps).build().unwrap();
	let nal = NaluHeader {
		ref_idc: 0,
		type_: NaluType::Slice,
	};
	let mut header = SliceHeaderBuilder::new(&sps, &pps, slice_type).build(nal).unwrap();
	header.frame_num = frame_num;
	[header.num_ref_idx_l0_active, header.num_ref_idx_l1_active] = active;
	header
}

/// The `frame_num` of each entry, or the error.
fn numbers(dpb: &Dpb<u32>, header: &SliceHeader, poc: i32) -> Result<[Vec<Option<u32>>; 2], Error> {
	let lists = dpb.lists(header, poc)?;
	Ok(lists.map(|list| list.iter().map(|entry| entry.map(|frame| frame.frame_num)).collect()))
}

/// The references and their marks.
fn marks(dpb: &Dpb<u32>) -> Vec<(u32, Mark)> {
	dpb.frames()
		.map(|frame| (frame.frame_num, frame.mark))
		.filter(|(_, mark)| *mark != Mark::Unused)
		.collect()
}

fn adaptive(ops: &[Mmco]) -> Marking {
	Marking::Adaptive(ops.to_vec())
}

#[test]
fn auto_traits() {
	fn check<T: Send + Sync + UnwindSafe + RefUnwindSafe>() {}
	check::<Dpb<Arc<u32>>>();
}

/// The buffer's size, references, and reordering depth (C.4.5.1, E.2.1).
#[test]
fn limits_follow_the_sps() {
	let mut sps = sps();
	sps.max_dpb_frames = 16;
	sps.max_num_ref_frames = 0;
	let of = |sps: &Sps| {
		let limits = Limits::new(sps).unwrap();
		(limits.size(), limits.references(), limits.reorder())
	};
	assert_eq!(
		of(&sps),
		(16, 1, 16),
		"without a VUI, frames reorder as far as they fit"
	);

	let mut intra = sps.clone();
	intra.profile = crate::Profile::High;
	intra.constraint_flags = 0x10;
	assert_eq!(of(&intra), (16, 1, 0), "a High intra profile reorders nothing");

	let mut decode = sps.clone();
	decode.pic_order_cnt = PicOrderCnt::Decode;
	assert_eq!(of(&decode), (16, 1, 0), "output order is decoding order");

	let declared = |max_num_reorder_frames, max_dec_frame_buffering| {
		let mut declared = sps.clone();
		declared.max_num_ref_frames = 1;
		declared.vui = Some(Vui {
			aspect_ratio: None,
			overscan_appropriate: None,
			video_signal: None,
			chroma_loc: None,
			timing: None,
			nal_hrd: None,
			vcl_hrd: None,
			low_delay_hrd: false,
			pic_struct_present: false,
			restriction: Some(Restriction {
				motion_vectors_over_pic_boundaries: true,
				max_bytes_per_pic_denom: 2,
				max_bits_per_mb_denom: 1,
				log2_max_mv_length_horizontal: 16,
				log2_max_mv_length_vertical: 16,
				max_num_reorder_frames,
				max_dec_frame_buffering,
			}),
		});
		declared
	};
	assert_eq!(of(&declared(0, 1)), (1, 1, 0));
	assert_eq!(of(&declared(5, 2)), (2, 1, 2), "the size bounds the reordering");
	assert_eq!(of(&declared(0, 0)), (1, 1, 0), "the references fit");
	assert_eq!(Limits::new(&declared(0, 17)), Err(Error::Level));
	let with = Limits::new(&declared(0, 2)).unwrap().with_reorder(9);
	assert_eq!(with.reorder(), 2);
}

/// Skipping the middle of a gap leaves what storing every frame of it would, whatever the window
/// held before and wherever `frame_num` wraps.
#[test]
fn gaps_skip_the_middle() {
	for references in 1..=3 {
		for size in references..=4 {
			let limits = Limits {
				size,
				references,
				reorder: size,
				..LIMITS
			};
			for held in 1..=references as u32 {
				for waiting in [false, true] {
					for previous in 0..16 {
						for frame_num in 0..16 {
							let mut dpb = empty(limits.with_reorder(if waiting { size } else { 0 }));
							let mut start = Vec::new();
							for back in (0..held).rev() {
								let number = (previous + 16 - back) % 16;
								dpb.store(picture(number, 0, Mark::Short), Some(number), &mut start)
									.unwrap();
							}
							let mut every = dpb.clone();
							let (mut out, mut all) = (Vec::new(), Vec::new());
							for number in limits.gap(previous, frame_num) {
								dpb.infer(number, 0, &mut out).unwrap();
							}
							let mut number = (previous + 1) % 16;
							while number != frame_num {
								every.infer(number, 0, &mut all).unwrap();
								number = (number + 1) % 16;
							}
							assert_eq!(out, all);
							let view = |dpb: &Dpb<u32>| -> Vec<_> {
								dpb.frames()
									.map(|it| (it.frame_num, it.mark, it.waiting, it.handle.copied()))
									.collect()
							};
							assert_eq!(view(&dpb), view(&every), "{limits:?} {held} {previous} {frame_num}");
						}
					}
				}
			}
		}
	}
	let long = Limits {
		references: 3,
		max_frame_num: 65536,
		..LIMITS
	};
	assert_eq!(long.gap(0, 60000).collect::<Vec<_>>(), [1, 2, 3, 59997, 59998, 59999]);
	assert_eq!(long.gap(7, 8).count(), 0);
}

/// A picture behind one already output is refused before it waits, until an IDR picture or
/// `memory_management_control_operation` 5 starts the counts over.
#[test]
fn an_earlier_poc_is_refused() {
	let mut dpb = empty(LIMITS);
	let mut out = Vec::new();
	dpb.store(picture(0, 130, Mark::Unused), Some(0), &mut out).unwrap();
	assert_eq!(out, [0]);
	// The buffer has room, but 4 still follows the 130 already output. A reference stays to
	// predict from, never waiting for output.
	let late = |mark| picture(1, 4, mark);
	assert_eq!(dpb.store(late(Mark::Unused), Some(1), &mut out), Err(Error::Order));
	assert!(dpb.is_empty());
	assert_eq!(dpb.store(late(Mark::Short), Some(1), &mut out), Err(Error::Order));
	assert_eq!(
		dpb.frames().map(|it| (it.waiting, it.handle)).collect::<Vec<_>>(),
		[(false, Some(&1))]
	);
	assert_eq!(out, [0]);
	// An equal count is no violation.
	dpb.store(picture(2, 130, Mark::Unused), Some(2), &mut out).unwrap();
	dpb.flush(&mut out);
	dpb.store(picture(3, 0, Mark::Unused), Some(3), &mut out).unwrap();
	dpb.store(picture(4, 9, Mark::Unused), Some(4), &mut out).unwrap();
	dpb.clear();
	dpb.store(picture(5, 0, Mark::Unused), Some(5), &mut out).unwrap();
	assert_eq!(out, [0, 2, 3, 4, 5]);
}

/// A picture bumped to make room is the last output, and one that then precedes it is refused,
/// whether it would wait or go straight out.
#[test]
fn a_poc_before_one_bumped_for_room_is_refused() {
	let limits = Limits {
		size: 1,
		references: 1,
		reorder: 1,
		..LIMITS
	};
	// 130 goes out for 4, which is refused (moq-dev/kodecs#151).
	let (mut dpb, mut out) = (empty(limits), Vec::new());
	dpb.store(picture(0, 130, Mark::Unused), Some(0), &mut out).unwrap();
	assert_eq!(
		dpb.store(picture(1, 4, Mark::Short), Some(1), &mut out),
		Err(Error::Order)
	);
	assert_eq!(out, [0]);
	assert_eq!(dpb.frames().map(|it| it.waiting).collect::<Vec<_>>(), [false]);
	// A picture that is no reference and precedes everything waiting goes straight out, after 130.
	let (mut dpb, mut out) = (empty(limits), Vec::new());
	dpb.store(picture(0, 130, Mark::Short), Some(0), &mut out).unwrap();
	assert_eq!(out, []);
	dpb.store(picture(1, 140, Mark::Unused), Some(1), &mut out).unwrap();
	assert_eq!(
		dpb.store(picture(1, 135, Mark::Unused), Some(2), &mut out),
		Err(Error::Order)
	);
	dpb.store(picture(1, 150, Mark::Unused), Some(3), &mut out).unwrap();
	assert_eq!(out, [0, 1, 3]);
	// A second reference has nowhere to go.
	assert_eq!(
		dpb.store(picture(1, 160, Mark::Short), Some(4), &mut out),
		Err(Error::Reference)
	);
	assert_eq!((out.len(), dpb.len()), (3, 1));
}

/// A tolerated late picture goes out, and one more frame waits from then on, also after an IDR
/// picture and its SPS.
#[test]
fn a_tolerated_late_picture_deepens_the_reordering() {
	let mut dpb = Dpb::new(Late::Tolerate);
	dpb.configure(&LIMITS);
	let mut out = Vec::new();
	dpb.store(picture(0, 8, Mark::Short), Some(0), &mut out).unwrap();
	assert_eq!(out, [0], "nothing waits at first");
	dpb.store(picture(1, 4, Mark::Unused), Some(1), &mut out).unwrap();
	dpb.store(picture(1, 12, Mark::Unused), Some(2), &mut out).unwrap();
	assert_eq!((dpb.shortfall(), &out[..]), (1, &[0, 1][..]));
	for forget in [Dpb::flush, |dpb: &mut Dpb<u32>, _: &mut Vec<u32>| dpb.clear()] {
		forget(&mut dpb, &mut out);
		dpb.configure(&LIMITS);
		out.clear();
		dpb.store(picture(0, 8, Mark::Short), Some(3), &mut out).unwrap();
		dpb.store(picture(1, 4, Mark::Unused), Some(4), &mut out).unwrap();
		assert_eq!((dpb.shortfall(), &out[..]), (1, &[4][..]), "now in order");
	}
}

/// A command that names a frame the buffer lacks is an error, and undoes those before it.
#[test]
fn commands_name_held_frames() {
	let short = |difference| Mmco::ForgetShort(difference);
	let mut dpb = references(&[1, 2]);
	assert_eq!(dpb.mark(3, &adaptive(&[short(0)])), Ok(Mark::Short));
	assert_eq!(marks(&dpb), [(1, Mark::Short)]);

	for (ops, error) in [
		(vec![short(0), short(2)], Error::Reference),
		(vec![short(0), Mmco::ForgetLong(0)], Error::Reference),
		(vec![short(0), Mmco::ShortToLong(5, 0)], Error::Reference),
		// No long-term index is allowed until MaxLongTermFrameIdx is set, or past it.
		(vec![short(0), Mmco::CurrentToLong(0)], Error::Range),
		(vec![Mmco::MaxLong(1), Mmco::CurrentToLong(1)], Error::Range),
		(vec![Mmco::MaxLong(1), Mmco::ShortToLong(0, 1)], Error::Range),
		// Nor may a later command disallow the one the current picture took.
		(
			vec![Mmco::MaxLong(2), Mmco::CurrentToLong(1), Mmco::MaxLong(1)],
			Error::Range,
		),
	] {
		let mut dpb = references(&[1, 2]);
		assert_eq!(dpb.mark(3, &adaptive(&ops)), Err(error), "{ops:?}");
		assert_eq!(marks(&dpb), [(1, Mark::Short), (2, Mark::Short)], "{ops:?}");
		assert_eq!(
			dpb.mark(3, &adaptive(&[Mmco::CurrentToLong(0)])),
			Err(Error::Range),
			"{ops:?}"
		);
	}
}

/// Each `LongTermFrameIdx` names one frame, the last to take it.
#[test]
fn long_term_indices_move() {
	let mut dpb = references(&[1, 2, 3]);
	let ops = [
		Mmco::MaxLong(2),
		Mmco::ShortToLong(2, 0),
		Mmco::ShortToLong(1, 1),
		Mmco::ShortToLong(0, 0),
	];
	assert_eq!(dpb.mark(4, &adaptive(&ops)), Ok(Mark::Short));
	assert_eq!(marks(&dpb), [(2, Mark::Long(1)), (3, Mark::Long(0))]);
	assert_eq!(dpb.mark(4, &adaptive(&[Mmco::MaxLong(1)])), Ok(Mark::Short));
	assert_eq!(marks(&dpb), [(3, Mark::Long(0))]);
	assert_eq!(dpb.mark(4, &adaptive(&[Mmco::CurrentToLong(0)])), Ok(Mark::Long(0)));
	assert_eq!(marks(&dpb), []);
	assert_eq!(dpb.mark(0, &Marking::Idr(false, true)), Ok(Mark::Long(0)));
	assert_eq!(dpb.mark(0, &Marking::Idr(false, false)), Ok(Mark::Short));
	// That leaves "no long-term frame indices".
	assert_eq!(dpb.mark(1, &adaptive(&[Mmco::CurrentToLong(0)])), Err(Error::Range));
}

/// After a recovery point, commands that name missing frames change nothing but the index a
/// missing frame takes.
#[test]
fn commands_after_joining_may_name_missing_frames() {
	let mut dpb = references(&[2, 3]);
	let long = adaptive(&[Mmco::MaxLong(1), Mmco::ShortToLong(0, 0)]);
	assert_eq!(dpb.mark(4, &long), Ok(Mark::Short));
	let missing = adaptive(&[Mmco::ForgetShort(9), Mmco::ForgetLong(7)]);
	assert_eq!(dpb.mark_joined(4, &missing), Ok(Mark::Short));
	assert_eq!(marks(&dpb), [(2, Mark::Short), (3, Mark::Long(0))]);
	assert_eq!(
		dpb.mark_joined(4, &adaptive(&[Mmco::ShortToLong(9, 0)])),
		Ok(Mark::Short)
	);
	assert_eq!(marks(&dpb), [(2, Mark::Short)]);
}

/// The sliding window drops the short-term frame with the least `FrameNumWrap`, and has none to
/// drop among long-term ones.
#[test]
fn the_window_slides() {
	let mut dpb = references(&[14, 15, 0, 1]);
	assert_eq!(dpb.mark(2, &Marking::Sliding), Ok(Mark::Short));
	assert_eq!(marks(&dpb).iter().map(|it| it.0).collect::<Vec<_>>(), [15, 0, 1]);

	let limits = Limits {
		references: 1,
		..LIMITS
	};
	let mut dpb = empty(limits);
	let mark = dpb.mark(0, &Marking::Idr(false, true)).unwrap();
	dpb.store(picture(0, 0, mark), Some(0), &mut Vec::new()).unwrap();
	assert_eq!(dpb.mark(1, &Marking::Sliding), Err(Error::Reference));
	assert_eq!(dpb.infer(1, 0, &mut Vec::new()), Err(Error::Reference));
}

/// No two short-term frames share a `frame_num` (7.4.3). A picture that would is refused, and a frame that a gap implies
/// takes the place of the one before, which the stream released in a picture that is lost.
#[test]
fn short_term_numbers_are_sole() {
	let mut dpb = references(&[3, 4]);
	let mut out = Vec::new();
	let again = |mark| picture(3, 9, mark);
	assert_eq!(dpb.store(again(Mark::Short), Some(9), &mut out), Err(Error::Reference));
	assert_eq!(marks(&dpb), [(3, Mark::Short), (4, Mark::Short)]);
	assert_eq!(out, []);
	dpb.infer(3, 9, &mut out).unwrap();
	assert_eq!(marks(&dpb), [(4, Mark::Short), (3, Mark::Short)]);
	assert!(dpb.frames().any(|it| it.frame_num == 3 && it.handle.is_none()));

	// Other frames may have the same number.
	let mut dpb = references(&[3]);
	dpb.mark(4, &adaptive(&[Mmco::MaxLong(2), Mmco::ShortToLong(0, 0)]))
		.unwrap();
	dpb.store(again(Mark::Short), Some(9), &mut out).unwrap();
	dpb.store(again(Mark::Unused), Some(10), &mut out).unwrap();
	dpb.store(again(Mark::Long(1)), Some(11), &mut out).unwrap();
	assert_eq!(marks(&dpb), [(3, Mark::Long(0)), (3, Mark::Short), (3, Mark::Long(1))]);
	assert_eq!(out, [9, 10, 11]);
}

/// `RefPicList0` of a P slice orders short-term frames by descending `PicNum`, wrapping, then
/// long-term ones by index, and a modification moves one to the front.
#[test]
fn p_lists() {
	// 14 and 15 wrap below the current 1, so 0 comes first.
	let mut dpb = references(&[14, 0, 15]);
	let list = |dpb: &_, active, modifications: &[Modification]| {
		let mut header = header(SliceType::P, 1, [active, 0]);
		header.modification_l0 = Some(modifications.to_vec());
		let [list0, list1] = numbers(dpb, &header, 0)?;
		assert_eq!(list1, []);
		Ok::<_, Error>(list0)
	};
	assert_eq!(list(&dpb, 3, &[]), Ok(vec![Some(0), Some(15), Some(14)]));
	// Fewer frames than entries leaves the rest empty, and more drops the tail.
	assert_eq!(list(&dpb, 4, &[]), Ok(vec![Some(0), Some(15), Some(14), None]));
	assert_eq!(list(&dpb, 1, &[]), Ok(vec![Some(0)]));
	// PicNum 1 - 3 = -2 is frame 14.
	let to_front = |idc, value| Modification { idc, value };
	assert_eq!(list(&dpb, 3, &[to_front(0, 2)]), Ok(vec![Some(14), Some(0), Some(15)]));
	// The second counts from the first, up by 1 to frame 15, and the unused entries stay last.
	let both = [to_front(0, 2), to_front(1, 0)];
	assert_eq!(list(&dpb, 5, &both), Ok(vec![Some(14), Some(15), Some(0), None, None]));

	assert_eq!(list(&dpb, 1, &[to_front(0, 0); 2]), Err(Error::Range), "past the end");
	assert_eq!(list(&dpb, 2, &[to_front(0, 16)]), Err(Error::Range), "past MaxPicNum");
	assert_eq!(
		list(&dpb, 2, &[to_front(0, 4)]),
		Err(Error::Reference),
		"a missing frame"
	);
	assert_eq!(
		list(&dpb, 2, &[to_front(2, 0)]),
		Err(Error::Reference),
		"a missing index"
	);

	dpb.mark(1, &adaptive(&[Mmco::MaxLong(1), Mmco::ShortToLong(0, 0)]))
		.unwrap();
	assert_eq!(list(&dpb, 3, &[]), Ok(vec![Some(15), Some(14), Some(0)]));
	assert_eq!(list(&dpb, 3, &[to_front(2, 0)]), Ok(vec![Some(0), Some(15), Some(14)]));
}

/// B slices' lists order frames by `PicOrderCnt` around the current picture's, and list 1 swaps
/// its first two entries when it matches list 0. An inferred frame has a place only under types 1
/// and 2, and no command may name it.
#[test]
fn b_lists() {
	for (lsb, expected) in [
		(
			false,
			[vec![Some(2), Some(0), Some(1)], vec![Some(1), Some(2), Some(0)]],
		),
		// Every frame then precedes the current picture, so list 1 swaps.
		(true, [vec![Some(2), Some(0), None], vec![Some(0), Some(2), None]]),
	] {
		let mut dpb = empty(Limits { lsb, ..LIMITS });
		let mut out = Vec::new();
		dpb.store(picture(0, 0, Mark::Short), Some(0), &mut out).unwrap();
		dpb.infer(1, 8, &mut out).unwrap();
		dpb.store(picture(2, 4, Mark::Short), Some(2), &mut out).unwrap();
		assert_eq!(out, [0, 2]);

		let mut header = header(SliceType::B, 3, [3, 3]);
		assert_eq!(numbers(&dpb, &header, 6), Ok(expected));
		for list in dpb.lists(&header, 6).unwrap() {
			for frame in list.into_iter().flatten() {
				assert_eq!(frame.handle.is_none(), frame.frame_num == 1);
			}
		}
		header.modification_l1 = Some(vec![Modification { idc: 0, value: 1 }]);
		assert_eq!(numbers(&dpb, &header, 6), Err(Error::Reference));

		let promote = |difference| adaptive(&[Mmco::MaxLong(1), Mmco::ShortToLong(difference, 0)]);
		assert_eq!(dpb.mark(3, &promote(1)), Err(Error::Reference));
		assert_eq!(dpb.mark(3, &promote(0)), Ok(Mark::Short));
	}
}

/// An I slice has no lists, whatever its header holds.
#[test]
fn intra_slices_have_no_lists() {
	let dpb = references(&[0, 1]);
	assert_eq!(numbers(&dpb, &header(SliceType::I, 2, [2, 2]), 0), Ok([vec![], vec![]]));
}

/// The buffer keeps a handle only while its frame is a reference or waits.
#[test]
fn handles_drop_with_their_frames() {
	let handle = Arc::new(());
	let mut dpb = Dpb::new(Late::Refuse);
	dpb.configure(&Limits { reorder: 1, ..LIMITS });
	let mut out = Vec::new();
	dpb.store(picture(0, 0, Mark::Unused), Some(Arc::clone(&handle)), &mut out)
		.unwrap();
	assert_eq!((out.len(), Arc::strong_count(&handle)), (0, 2));
	dpb.store(picture(0, 2, Mark::Short), Some(Arc::new(())), &mut out)
		.unwrap();
	assert_eq!((out.len(), Arc::strong_count(&handle)), (1, 2), "only `out` holds it");
	let copy = dpb.clone();
	drop(copy);
	assert_eq!(
		dpb.store(picture(1, -1, Mark::Unused), Some(Arc::clone(&handle)), &mut out),
		Err(Error::Order)
	);
	assert_eq!(Arc::strong_count(&handle), 2, "a refused picture stays nowhere");
	dpb.store(picture(1, 4, Mark::Unused), Some(Arc::clone(&handle)), &mut out)
		.unwrap();
	assert_eq!(Arc::strong_count(&handle), 3);
	dpb.clear();
	assert_eq!(Arc::strong_count(&handle), 2);
}
