//! Hand-built streams of one-macroblock pictures, each a flat colour of its own or a copy of one
//! reference, whose lists hold frames from before the recovery point they are joined at.

use kodecs_h264::{
	Error, Level, Marking, Mmco, Modification, Nalu, NaluHeader, NaluType, PicOrderCnt, Pps, PpsBuilder, Profile,
	SliceHeaderBuilder, SliceType, Sps, SpsBuilder, escape, unescape,
};

/// The recovery point SEI message: `recovery_frame_cnt` 0, `exact_match_flag` 1.
const RECOVERY: [u8; 5] = [6, 6, 1, 0xc4, 0x80];

/// What a picture's macroblock holds.
#[derive(Clone, Copy)]
enum Block {
	/// Every sample this value, as I_PCM.
	Flat(u8),
	/// A copy of this entry of this list.
	Copy { list: u8, index: u32 },
}

struct Stream {
	sps: Sps,
	pps: Pps,
	nals: Vec<Vec<u8>>,
}

impl Stream {
	fn new(max_num_ref_frames: u8, gaps: bool) -> Self {
		Self::with_order(max_num_ref_frames, gaps, PicOrderCnt::Lsb { log2_max_lsb: 8 })
	}

	fn with_order(max_num_ref_frames: u8, gaps: bool, order: PicOrderCnt) -> Self {
		let mut sps = SpsBuilder::new(Profile::Main, Level::L1)
			.resolution(16, 16)
			.max_num_ref_frames(max_num_ref_frames)
			.pic_order_cnt(order)
			.build()
			.unwrap();
		sps.gaps_in_frame_num_allowed = gaps;
		let pps = PpsBuilder::new(&sps).build().unwrap();
		let mut out = Vec::new();
		sps.write(3, &mut out).unwrap();
		pps.write(3, &mut out).unwrap();
		let nals = super::split(&out);
		Self { sps, pps, nals }
	}

	/// Appends a picture, a reference when it has a `marking`.
	fn picture(
		&mut self,
		slice_type: SliceType,
		(frame_num, poc): (u32, u32),
		marking: Option<Marking>,
		first: Option<Modification>,
		block: Block,
	) -> &mut Self {
		let idr = matches!(marking, Some(Marking::Idr(..)));
		let nal = NaluHeader {
			ref_idc: marking.is_some().into(),
			type_: if idr { NaluType::SliceIdr } else { NaluType::Slice },
		};
		let mut builder = SliceHeaderBuilder::new(&self.sps, &self.pps, slice_type)
			.frame_num(frame_num)
			.pic_order_cnt_lsb(poc);
		if idr {
			builder = builder.idr_pic_id(0);
		}
		let mut header = builder.build(nal).unwrap();
		header.marking = marking;
		// Every list longer than two entries, so an index is a plain ue(v).
		let active = |inter: bool| if inter { 6 } else { 0 };
		header.num_ref_idx_l0_active = active(slice_type.inter());
		header.num_ref_idx_l1_active = active(slice_type == SliceType::B);
		header.modification_l0 = first.map(|m| vec![m]);

		let mut out = Vec::new();
		let padding = header.write(nal, &self.sps, &self.pps, &mut out).unwrap();
		let rbsp = unescape(Nalu::new(&out[4..], out.len()).unwrap().payload, out.len()).unwrap();
		let mut bits: Vec<bool> = rbsp
			.iter()
			.flat_map(|b| (0..8).rev().map(move |i| b >> i & 1 == 1))
			.collect();
		bits.truncate(bits.len() - usize::from(padding));
		let ue = |bits: &mut Vec<bool>, value: u32| {
			let len = (value + 1).ilog2();
			bits.extend((0..len).map(|_| false));
			bits.extend((0..=len).rev().map(|i| (value + 1) >> i & 1 == 1));
		};
		if slice_type.inter() {
			ue(&mut bits, 0); // mb_skip_run
		}
		match block {
			Block::Flat(value) => {
				let intra = match slice_type {
					SliceType::P => 5,
					SliceType::B => 23,
					_ => 0,
				};
				ue(&mut bits, intra + 25);
				bits.resize(bits.len().next_multiple_of(8), false);
				bits.extend((0..384).flat_map(|_| (0..8).rev().map(move |i| value >> i & 1 == 1)));
			}
			Block::Copy { list, index } => {
				// P_L0_16x16, or B_L0_16x16 or B_L1_16x16; ref_idx; a zero mvd, and no residual.
				ue(
					&mut bits,
					if slice_type == SliceType::B {
						1 + u32::from(list)
					} else {
						0
					},
				);
				ue(&mut bits, index);
				bits.extend([true; 3]);
			}
		}
		bits.push(true);
		let rbsp: Vec<u8> = bits
			.chunks(8)
			.map(|bits| {
				bits.iter()
					.enumerate()
					.fold(0, |byte, (i, &bit)| byte | u8::from(bit) << (7 - i))
			})
			.collect();
		let mut unit = vec![out[4]];
		escape(&rbsp, &mut unit);
		self.nals.push(unit);
		self
	}

	/// An IDR picture, long-term if `long`.
	fn idr(&mut self, long: bool, value: u8) -> &mut Self {
		self.picture(
			SliceType::I,
			(0, 0),
			Some(Marking::Idr(false, long)),
			None,
			Block::Flat(value),
		)
	}

	/// An I picture at a recovery point.
	fn recovery(&mut self, order: (u32, u32), value: u8) -> &mut Self {
		self.nals.push(RECOVERY.to_vec());
		self.picture(SliceType::I, order, Some(Marking::Sliding), None, Block::Flat(value))
	}

	/// A flat P picture.
	fn p(&mut self, order: (u32, u32), value: u8) -> &mut Self {
		self.picture(SliceType::P, order, Some(Marking::Sliding), None, Block::Flat(value))
	}

	/// The last picture's value, or why it was refused: decoding the whole stream, and joining at
	/// its recovery point.
	fn last(&self) -> [Result<u8, Error>; 2] {
		let start = self.nals.iter().position(|nal| nal[..] == RECOVERY).unwrap();
		[2, start].map(|start| self.last_from(start))
	}

	/// The last picture's value or error, without the pictures before unit `start`.
	fn last_from(&self, start: usize) -> Result<u8, Error> {
		let last = self.nals.len() - 1;
		let (pictures, errors) = super::decode(super::all(&self.nals).filter(|&(i, _)| i < 2 || i >= start));
		if let Some(&(i, err)) = errors.first() {
			assert_eq!(i, last, "only the last picture fails: {errors:?}");
			return Err(err);
		}
		let (_, samples) = pictures
			.iter()
			.find(|(tag, _)| *tag == last as u64)
			.expect("the last picture");
		Ok(samples[0])
	}
}

/// A stream whose buffer holds 10 at picture order count 0 and 20 at 4 from before the recovery
/// point, 30 at 16, then 40 at 24 and 50 at 32, ending in a B picture at 20.
fn between(max_num_ref_frames: u8, list: u8, index: u32) -> [Result<u8, Error>; 2] {
	let mut stream = Stream::new(max_num_ref_frames, false);
	stream
		.idr(false, 10)
		.p((1, 4), 20)
		.recovery((2, 16), 30)
		.p((3, 24), 40)
		.p((4, 32), 50);
	stream.picture(SliceType::B, (5, 20), None, None, Block::Copy { list, index });
	stream.last()
}

/// In list 0 the frames after a B picture follow those the joined buffer lacks, so they have no
/// known index; in list 1 they come first.
#[test]
fn indices_past_missing_frames() {
	assert_eq!(between(5, 0, 0), [Ok(30), Ok(30)]);
	assert_eq!(between(5, 0, 1), [Ok(20), Err(Error::Reference)]);
	assert_eq!(between(5, 0, 3), [Ok(40), Err(Error::Reference)]);
	assert_eq!(between(5, 1, 0), [Ok(40), Ok(40)]);
	assert_eq!(between(5, 1, 2), [Ok(30), Ok(30)]);
	assert_eq!(between(5, 1, 3), [Ok(20), Err(Error::Reference)]);
}

/// With as many frames since the recovery point as the stream keeps, none are missing.
#[test]
fn indices_once_the_buffer_fills() {
	assert_eq!(between(3, 0, 1), [Ok(40), Ok(40)]);
	assert_eq!(between(3, 0, 2), [Ok(50), Ok(50)]);
}

/// With no frame after a B picture, list 1 swaps its first two entries, one of which the joined
/// buffer may lack.
#[test]
fn swapped_list_lacks_a_frame() {
	let last = |list| {
		let mut stream = Stream::new(5, false);
		stream.idr(false, 10).recovery((1, 16), 30);
		stream.picture(SliceType::B, (2, 20), None, None, Block::Copy { list, index: 0 });
		stream.last()
	};
	assert_eq!(last(0), [Ok(30), Ok(30)]);
	assert_eq!(last(1), [Ok(10), Err(Error::Reference)]);
}

/// Long-term frames come last in a P picture's list, so only a command finds one after joining,
/// and commands may forget or replace frames from before the recovery point.
#[test]
fn long_term_frames() {
	let last = |then: Option<Mmco>, first: Option<Modification>, index| {
		let mut stream = Stream::new(6, false);
		stream.idr(true, 10).p((1, 4), 20).recovery((2, 16), 30);
		// 40 becomes long-term at index 1, beside 10 at 0.
		let ops = vec![Mmco::MaxLong(2), Mmco::CurrentToLong(1)];
		stream.picture(
			SliceType::P,
			(3, 24),
			Some(Marking::Adaptive(ops)),
			None,
			Block::Flat(40),
		);
		let marking = then.map_or(Marking::Sliding, |op| Marking::Adaptive(vec![op]));
		stream.picture(SliceType::P, (4, 32), Some(marking), None, Block::Flat(50));
		stream.picture(SliceType::P, (5, 40), None, first, Block::Copy { list: 0, index });
		stream.last()
	};
	let long = |value| Some(Modification { idc: 2, value });
	let missing = Err(Error::Reference);
	// The list holds 50, 30, 20, then the long-term 10 and 40.
	assert_eq!(last(None, None, 1), [Ok(30), Ok(30)]);
	assert_eq!(last(None, None, 2), [Ok(20), missing]);
	assert_eq!(last(None, None, 4), [Ok(40), missing]);
	assert_eq!(last(None, long(1), 0), [Ok(40), Ok(40)]);
	// Forgetting 20, by its distance, or 10.
	assert_eq!(last(Some(Mmco::ForgetShort(2)), long(1), 0), [Ok(40), Ok(40)]);
	assert_eq!(last(Some(Mmco::ForgetLong(0)), long(1), 0), [Ok(40), Ok(40)]);
	// 20 takes index 1 from 40.
	assert_eq!(last(Some(Mmco::ShortToLong(2, 1)), long(1), 0), [Ok(20), missing]);
}

/// A long-term index the stream allowed before the recovery point is still allowed after it.
#[test]
fn long_term_limit_from_before() {
	let mut stream = Stream::new(3, false);
	stream.idr(true, 10).recovery((1, 16), 30);
	let marking = Marking::Adaptive(vec![Mmco::CurrentToLong(0)]);
	stream.picture(SliceType::P, (2, 24), Some(marking), None, Block::Flat(40));
	let first = Some(Modification { idc: 2, value: 0 });
	stream.picture(SliceType::P, (3, 32), None, first, Block::Copy { list: 0, index: 0 });
	assert_eq!(stream.last(), [Ok(40), Ok(40)]);
}

/// Losing an IDR picture shows when the next picture repeats a `frame_num`, whether or not the
/// stream allows gaps.
#[test]
fn repeated_frame_num() {
	for gaps in [false, true] {
		let mut stream = Stream::new(1, gaps);
		stream.idr(false, 10).p((1, 4), 20).idr(false, 30);
		stream.picture(SliceType::P, (1, 4), None, None, Block::Copy { list: 0, index: 0 });
		assert_eq!(stream.last_from(2), Ok(30));
		stream.nals.remove(4);
		assert_eq!(stream.last_from(2), Err(Error::Reference), "gaps allowed: {gaps}");
	}
}

/// After a full gap the inferred frames precede both surviving coded references
/// in output order. List 0 of the P slice and the swapped list 1 of the B slice
/// must both pick the new frame 1.
#[test]
fn wrapping_gap_prediction() {
	let cycle = PicOrderCnt::Cycle {
		delta_always_zero: true,
		offset_for_non_ref_pic: 1,
		offset_for_top_to_bottom_field: 0,
		offset_for_ref_frame: vec![2],
	};
	for order in [PicOrderCnt::Decode, cycle] {
		let mut stream = Stream::with_order(4, true, order);
		let copy = |list| Block::Copy { list, index: 0 };
		stream
			.idr(false, 10)
			.p((1, 0), 20)
			.p((1, 0), 30)
			.picture(SliceType::P, (2, 0), None, None, copy(0))
			.p((2, 0), 40)
			.picture(SliceType::B, (3, 0), None, None, copy(1));
		let pictures = super::reference(&stream.nals);
		let values: Vec<_> = pictures.iter().map(|(_, samples)| samples[0]).collect();
		assert_eq!(values, [10, 20, 30, 30, 40, 30]);
	}
}
