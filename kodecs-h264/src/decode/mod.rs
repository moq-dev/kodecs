//! The decoder: Constrained Baseline (CAVLC, I and P slices) for progressive 8-bit 4:2:0.

#[cfg(not(verus_keep_ghost))]
macro_rules! proof {
	($($proof:tt)*) => {};
}

mod cavlc;
mod deblock;
mod intra;
mod macroblock;
mod mc;
mod picture;
mod refs;
mod slice;
mod state;
mod tables;
mod transform;

use std::collections::VecDeque;
use std::sync::Arc;

pub use picture::{Picture, PlaneRef};

use crate::syntax::{
	BitReader, Error, Marking, Mmco, NaluHeader, NaluType, Parser, PicOrderCnt, Pps, SliceHeader, SliceType, Sps, Unit,
	unescape,
};
use mc::Kernels;
use refs::{Current, Dpb, Frame, Ref};
use state::{Mbs, SliceParams};

/// The largest NAL unit the decoder's parser takes, in bytes, before each SPS's level bounds
/// the units after it.
const MAX_NAL_BYTES: usize = 1 << 24;

/// An H.264 decoder for progressive 8-bit 4:2:0 Constrained Baseline streams: CAVLC, I and P
/// slices, and slices in order.
///
/// Feed it NAL units in decoding order with [`decode`](Self::decode), and after each take the
/// pictures ready for output with [`next_picture`](Self::next_picture) until it returns `None`;
/// [`flush`](Self::flush) releases the rest at the end of the stream. A stream outside that
/// scope, such as CABAC, B slices, or interlacing, fails with [`Error::Unsupported`], and a
/// damaged one with another [`Error`]: nothing is concealed. After an error, decoding resumes
/// at the next picture that needs nothing the error lost.
pub struct Decoder {
	parser: Parser,
	kernels: Kernels,
	dpb: Dpb,
	/// The picture being decoded, until its last macroblock.
	building: Option<Building>,
	/// The SPS of the pictures decoded since the last IDR picture, and whether it passed the
	/// scope check.
	active: Option<Arc<Sps>>,
	/// Pictures ready for output, in order.
	out: VecDeque<Arc<Picture>>,
	/// The picture [`next_picture`](Self::next_picture) last returned.
	shown: Option<Arc<Picture>>,
	/// Picture buffers to reuse.
	free: Vec<Picture>,
	mbs: Mbs,
	order: Order,
	/// The id of the last picture or inferred frame.
	id: u64,
}

/// The state picture order counts and `frame_num` gaps carry from one picture to the next
/// (8.2.1, 7.4.3).
#[derive(Debug, Default, Clone, Copy)]
struct Order {
	/// `prevPicOrderCntMsb` and `prevPicOrderCntLsb`, for type 0.
	prev_msb: i64,
	prev_lsb: i64,
	/// `prevFrameNumOffset` and `prevFrameNum`, for types 1 and 2.
	prev_offset: i64,
	prev_frame_num: u32,
	/// `PrevRefFrameNum`.
	prev_ref_frame_num: u32,
}

/// The picture being decoded.
struct Building {
	pic: Picture,
	sps: Arc<Sps>,
	/// The first slice's header, which every later slice must agree with.
	header: SliceHeader,
	nal: NaluHeader,
	id: u64,
	poc: i64,
	/// `PicOrderCntMsb` (type 0) or `FrameNumOffset` (types 1 and 2), for the next picture.
	msb_or_offset: i64,
	/// The next macroblock in decoding order.
	next_mb: usize,
	/// The macroblock rows already deblocked.
	deblocked: usize,
	slices: Vec<SliceParams>,
}

impl Default for Decoder {
	fn default() -> Self {
		Self::new()
	}
}

impl Decoder {
	/// A decoder that has seen no parameter sets, using the fastest kernels this CPU runs.
	pub fn new() -> Self {
		Self {
			parser: Parser::new(MAX_NAL_BYTES),
			kernels: Kernels::detect(),
			dpb: Dpb::default(),
			building: None,
			active: None,
			out: VecDeque::new(),
			shown: None,
			free: Vec::new(),
			mbs: Mbs::default(),
			order: Order::default(),
			id: 0,
		}
	}

	/// Decodes one NAL unit, without its start code. The picture its slices belong to carries
	/// the `tag` of its first slice out through [`Picture::tag`].
	pub fn decode(&mut self, nal: &[u8], tag: u64) -> Result<(), Error> {
		let unit = self.parser.parse(nal)?;
		let Unit::Slice {
			nal: header_nal,
			header,
			sps,
			pps,
		} = unit
		else {
			return Ok(());
		};
		if header_nal.type_ == NaluType::SliceDpa {
			return Err(Error::Unsupported);
		}
		// A decoder may discard redundant pictures when the primary one decodes (7.4.3).
		if header.redundant_pic_cnt > 0 {
			return Ok(());
		}
		let result = self.slice(nal, header_nal, header, &sps, &pps, tag);
		if result.is_err() {
			self.building = None;
		}
		result
	}

	/// Ends the stream, releasing every picture held for output. A picture missing macroblocks
	/// is an error.
	pub fn flush(&mut self) -> Result<(), Error> {
		if self.building.take().is_some() {
			return Err(Error::Incomplete);
		}
		let mut out = Vec::new();
		self.dpb.flush(&mut out);
		self.out.extend(out);
		Ok(())
	}

	/// The next picture in output order, if one is ready, borrowed until the next call.
	pub fn next_picture(&mut self) -> Option<&Picture> {
		let next = self.out.pop_front()?;
		if let Some(shown) = self.shown.replace(next) {
			self.recycle(shown);
		}
		self.shown.as_deref()
	}

	/// Keeps a picture's buffer for reuse once nothing else holds it.
	fn recycle(&mut self, pic: Arc<Picture>) {
		if let Ok(pic) = Arc::try_unwrap(pic) {
			// Two spare buffers cover the picture being decoded and the one shown.
			if self.free.len() < 2 {
				self.free.push(pic);
			}
		}
	}

	/// Decodes one slice of the current picture, or starts the next picture with it.
	fn slice(
		&mut self,
		nal: &[u8],
		header_nal: NaluHeader,
		header: SliceHeader,
		sps: &Arc<Sps>,
		pps: &Arc<Pps>,
		tag: u64,
	) -> Result<(), Error> {
		check_scope(sps, pps, &header)?;
		match &self.building {
			None => {
				if header.first_mb_in_slice != 0 {
					return Err(Error::Incomplete);
				}
				self.start(header_nal, &header, sps, tag)?;
			}
			Some(b) => {
				let same = Arc::ptr_eq(&b.sps, sps)
					&& b.header.frame_num == header.frame_num
					&& b.header.idr_pic_id == header.idr_pic_id
					&& b.header.pic_order_cnt_lsb == header.pic_order_cnt_lsb
					&& b.header.delta_pic_order_cnt == header.delta_pic_order_cnt
					&& b.header.delta_pic_order_cnt_bottom == header.delta_pic_order_cnt_bottom
					&& b.header.marking == header.marking
					&& (b.nal.ref_idc == 0) == (header_nal.ref_idc == 0);
				if !same || header.first_mb_in_slice as usize != b.next_mb {
					return Err(Error::Incomplete);
				}
			}
		}

		let Some(building) = self.building.as_mut() else {
			return Err(Error::Incomplete);
		};
		let width = building.sps.width_mbs as usize;
		let height = building.sps.height_mbs as usize;
		let p = header.slice_type == SliceType::P;
		let refs = if p {
			let cur = current(&building.sps, header.frame_num);
			let active = header.num_ref_idx_l0_active as usize;
			let list = self.dpb.list0(&cur, active, header.modification_l0.as_deref())?;
			list.into_iter()
				.map(|i| i.and_then(|i| self.dpb.get(i)))
				.collect::<Vec<Option<Ref>>>()
		} else {
			Vec::new()
		};

		let index = building.slices.len() as u32;
		building.slices.push(SliceParams {
			disable: header.disable_deblocking_filter_idc,
			alpha_offset: header.slice_alpha_c0_offset_div2 << 1,
			beta_offset: header.slice_beta_offset_div2 << 1,
			chroma_qp_offset: [pps.chroma_qp_index_offset, pps.second_chroma_qp_index_offset],
		});

		let rbsp = unescape(&nal[1..], nal.len())?;
		let mut r = BitReader::rbsp(&rbsp, true)?;
		r.skip_bits(header.header_bit_size - 8)?;
		let mut decoder = slice::Slice {
			kernels: &self.kernels,
			pic: &mut building.pic,
			mbs: &mut self.mbs,
			refs: &refs,
			p,
			index,
			first: header.first_mb_in_slice as usize,
			height,
			qp: header.slice_qp,
			constrained: pps.constrained_intra_pred,
			chroma_qp_offset: [pps.chroma_qp_index_offset, pps.second_chroma_qp_index_offset],
		};
		let next = decoder.decode(&mut r)?;
		building.next_mb = next;

		// Each row is deblocked once the row below it, which predicts from its unfiltered
		// samples, is reconstructed.
		let complete = next / width;
		while building.deblocked + 1 < complete {
			deblock::row(
				&mut building.pic.planes,
				&self.mbs,
				&building.slices,
				building.deblocked,
			);
			building.deblocked += 1;
		}
		if next == width * height {
			self.finish()?;
		}
		Ok(())
	}

	/// Starts a picture with its first slice: the buffer's output and marking an IDR picture
	/// implies, any `frame_num` gap, and its picture order count.
	fn start(&mut self, nal: NaluHeader, header: &SliceHeader, sps: &Arc<Sps>, tag: u64) -> Result<(), Error> {
		let idr = header.idr_pic_id.is_some();
		let resized = self
			.active
			.as_ref()
			.is_none_or(|a| a.width_mbs != sps.width_mbs || a.height_mbs != sps.height_mbs);
		if !idr
			&& self
				.active
				.as_ref()
				.is_none_or(|a| !Arc::ptr_eq(a, sps) && **a != **sps)
		{
			// A sequence starts with an IDR picture, and its SPS holds until the next (7.4.1.2.1).
			return Err(Error::Reference);
		}
		let mut out = Vec::new();
		if idr {
			// Prior pictures go out, then nothing stays for reference (C.4.4).
			self.dpb.flush(&mut out);
			self.dpb.clear();
			self.order = Order::default();
			self.active = Some(Arc::clone(sps));
		}
		let cur = current(sps, header.frame_num);
		let size = dpb_size(sps);
		if !idr
			&& header.frame_num != self.order.prev_ref_frame_num
			&& header.frame_num != (self.order.prev_ref_frame_num + 1) % cur.max_frame_num
		{
			if !sps.gaps_in_frame_num_allowed {
				return Err(Error::Reference);
			}
			self.dpb
				.fill_gap(self.order.prev_ref_frame_num, &cur, size, &mut self.id, &mut out)?;
		}
		self.out.extend(out);

		let (poc, msb_or_offset) = self.poc(nal, header, sps)?;
		let (width, height) = (sps.width_mbs as usize, sps.height_mbs as usize);
		let crop = sps
			.crop
			.map_or([0; 4], |c| [c.left, c.right, c.top, c.bottom].map(|v| v as usize));
		if resized {
			self.free.clear();
		}
		let mut pic = match self.free.pop() {
			Some(pic) if pic.fits(width, height) => pic,
			_ => Picture::new(width, height, crop),
		};
		pic.crop = crop;
		pic.tag = tag;
		self.mbs.reset(width, height);
		self.id += 1;
		self.building = Some(Building {
			pic,
			sps: Arc::clone(sps),
			header: header.clone(),
			nal,
			id: self.id,
			poc,
			msb_or_offset,
			next_mb: 0,
			deblocked: 0,
			slices: Vec::new(),
		});
		Ok(())
	}

	/// `PicOrderCnt` of a frame (8.2.1), with the `PicOrderCntMsb` or `FrameNumOffset` the next
	/// picture derives its own from.
	fn poc(&self, nal: NaluHeader, header: &SliceHeader, sps: &Sps) -> Result<(i64, i64), Error> {
		let idr = header.idr_pic_id.is_some();
		let max_frame_num = 1i64 << sps.log2_max_frame_num;
		let frame_num = i64::from(header.frame_num);
		// FrameNumOffset, for types 1 and 2 (8-6, 8-11).
		let offset = if idr {
			0
		} else if self.order.prev_frame_num > header.frame_num {
			self.order.prev_offset + max_frame_num
		} else {
			self.order.prev_offset
		};
		let (top, bottom, carry) = match &sps.pic_order_cnt {
			PicOrderCnt::Lsb { log2_max_lsb } => {
				let max_lsb = 1i64 << log2_max_lsb;
				let lsb = i64::from(header.pic_order_cnt_lsb);
				let (prev_msb, prev_lsb) = (self.order.prev_msb, self.order.prev_lsb);
				let msb = if lsb < prev_lsb && prev_lsb - lsb >= max_lsb / 2 {
					prev_msb + max_lsb
				} else if lsb > prev_lsb && lsb - prev_lsb > max_lsb / 2 {
					prev_msb - max_lsb
				} else {
					prev_msb
				};
				let top = msb + lsb;
				(top, top + i64::from(header.delta_pic_order_cnt_bottom), msb)
			}
			PicOrderCnt::Cycle {
				offset_for_non_ref_pic,
				offset_for_top_to_bottom_field,
				offset_for_ref_frame,
				..
			} => {
				let cycle = offset_for_ref_frame.len() as i64;
				let mut abs = if cycle != 0 { offset + frame_num } else { 0 };
				if nal.ref_idc == 0 && abs > 0 {
					abs -= 1;
				}
				let mut expected = 0i64;
				if abs > 0 {
					let delta: i64 = offset_for_ref_frame.iter().map(|&o| i64::from(o)).sum();
					let (count, in_cycle) = ((abs - 1) / cycle, (abs - 1) % cycle);
					expected = count * delta;
					for &o in &offset_for_ref_frame[..=in_cycle as usize] {
						expected += i64::from(o);
					}
				}
				if nal.ref_idc == 0 {
					expected += i64::from(*offset_for_non_ref_pic);
				}
				let top = expected + i64::from(header.delta_pic_order_cnt[0]);
				let bottom =
					top + i64::from(*offset_for_top_to_bottom_field) + i64::from(header.delta_pic_order_cnt[1]);
				(top, bottom, offset)
			}
			PicOrderCnt::Decode => {
				let temp = if idr {
					0
				} else if nal.ref_idc == 0 {
					2 * (offset + frame_num) - 1
				} else {
					2 * (offset + frame_num)
				};
				(temp, temp, offset)
			}
		};
		let poc = top.min(bottom);
		// Picture order counts are 32-bit (8.2.1).
		if i32::try_from(top).is_err() || i32::try_from(bottom).is_err() {
			return Err(Error::Range);
		}
		Ok((poc, carry))
	}

	/// Finishes the picture once its last macroblock is decoded: the rest of the deblocking, its
	/// padding, its marking, and its place in the buffer.
	fn finish(&mut self) -> Result<(), Error> {
		let Some(mut b) = self.building.take() else {
			return Ok(());
		};
		let height = b.sps.height_mbs as usize;
		while b.deblocked < height {
			deblock::row(&mut b.pic.planes, &self.mbs, &b.slices, b.deblocked);
			b.deblocked += 1;
		}
		b.pic.extend();

		let idr = b.header.idr_pic_id.is_some();
		let reference = b.nal.ref_idc != 0;
		let cur = current(&b.sps, b.header.frame_num);
		let mut out = Vec::new();
		let mut long_term = None;
		let mut mmco5 = false;
		if reference {
			let (idr_long, ops): (Option<bool>, Option<&[Mmco]>) = match &b.header.marking {
				Some(Marking::Idr(_, long)) => (Some(*long), None),
				Some(Marking::Adaptive(ops)) => (None, Some(ops)),
				_ => (None, None),
			};
			mmco5 = ops.is_some_and(|ops| ops.contains(&Mmco::ForgetAll));
			long_term = self.dpb.mark(&cur, idr.then_some(idr_long.unwrap_or(false)), ops)?;
			if mmco5 {
				// As after an IDR picture, prior pictures go out before this one (C.4.4).
				self.dpb.flush(&mut out);
			}
			self.dpb.check_references(&cur, true)?;
		}

		// After memory_management_control_operation 5 the picture counts as frame_num 0 at
		// picture order count 0 (8.2.1).
		let (frame_num, poc) = if mmco5 { (0, 0) } else { (b.header.frame_num, b.poc) };
		let frame = Frame {
			pic: Some(Arc::new(b.pic)),
			id: b.id,
			frame_num,
			long_term,
			reference,
			output: true,
			poc: poc as i32,
		};
		self.dpb.store(frame, dpb_size(&b.sps), &mut out)?;
		self.out.extend(out);

		let order = &mut self.order;
		if matches!(b.sps.pic_order_cnt, PicOrderCnt::Lsb { .. }) {
			if reference {
				if mmco5 {
					// prevPicOrderCntLsb is the frame's TopFieldOrderCnt after the reset (8-3).
					let top = i64::from(b.header.pic_order_cnt_lsb) + b.msb_or_offset;
					order.prev_msb = 0;
					order.prev_lsb = top - b.poc;
				} else {
					order.prev_msb = b.msb_or_offset;
					order.prev_lsb = b.header.pic_order_cnt_lsb.into();
				}
			}
		} else {
			order.prev_offset = if mmco5 { 0 } else { b.msb_or_offset };
		}
		order.prev_frame_num = frame_num;
		if reference {
			order.prev_ref_frame_num = frame_num;
		}
		Ok(())
	}
}

/// The marking parameters of a picture of `sps` with `frame_num`.
fn current(sps: &Sps, frame_num: u32) -> Current {
	Current {
		frame_num,
		max_frame_num: 1 << sps.log2_max_frame_num,
		max_refs: usize::from(sps.max_num_ref_frames.max(1)),
	}
}

/// The decoded picture buffer's size in frames: `max_dec_frame_buffering` when the VUI gives it,
/// otherwise `MaxDpbFrames` (C.4.5.1, A.3.1).
fn dpb_size(sps: &Sps) -> usize {
	let size = match sps.vui.as_ref().and_then(|v| v.restriction) {
		Some(r) => r.max_dec_frame_buffering,
		None => sps.max_dpb_frames,
	};
	usize::from(size.max(sps.max_num_ref_frames).max(1))
}

/// Fails a slice outside the decoder's scope: anything but progressive 8-bit 4:2:0 CAVLC with
/// I and P slices, flat scaling, and no weighted prediction.
fn check_scope(sps: &Sps, pps: &Pps, header: &SliceHeader) -> Result<(), Error> {
	sps.check_decoder_scope()?;
	if pps.entropy_coding_mode
		|| pps.transform_8x8_mode
		|| pps.scaling.is_some()
		|| sps.scaling.is_some()
		|| !matches!(header.slice_type, SliceType::I | SliceType::P)
		|| (pps.weighted_pred && header.slice_type == SliceType::P)
	{
		return Err(Error::Unsupported);
	}
	Ok(())
}
