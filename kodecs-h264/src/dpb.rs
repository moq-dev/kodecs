//! The decoded picture buffer: reference marking (8.2.5), reference picture lists (8.2.4), and
//! output in picture order (C.4), for frames.
//!
//! A [`Dpb`] keeps a handle `H` for each frame, such as an `Arc` of its samples or a hardware
//! surface, and never looks at it. It gives a handle back when the picture is due for output, and
//! drops its own once the frame is neither a reference nor waiting. So a decoder does for each
//! picture:
//!
//! 1. [`flush`](Dpb::flush) or [`clear`](Dpb::clear) the buffer before an IDR picture, and
//!    [`configure`](Dpb::configure) it from the picture's SPS.
//! 2. [`infer`](Dpb::infer) the frames of a gap in `frame_num`, which [`Limits::gap`] lists.
//! 3. Predict each slice from its [`lists`](Dpb::lists).
//! 4. [`mark`](Dpb::mark) the references if the picture is one, and `flush` after
//!    `memory_management_control_operation` 5.
//! 5. [`store`](Dpb::store) the picture.
//!
//! Every command a stream sends names frames by number. One that names a frame the buffer lacks is
//! an [`Error`] rather than concealed.
//!
//! The state behind it is written and proven in Rattle: it holds at most 16 frames and never grows
//! past its [`Limits`], every list entry names a reference frame it holds, no two
//! frames share a `LongTermFrameIdx` and no two short-term ones a `frame_num`, the frame with the least `PicOrderCnt` always goes out first,
//! and nothing a stream sends makes it panic or loop. This module, which moves the handles, is only
//! tested.
//!
//! ```
//! use kodecs_h264::dpb::{Dpb, Late, Limits, Mark, Picture};
//! # let sps = kodecs_h264::Sps::parse(
//! #     &[
//! #         0x67, 0x42, 0xc0, 0x0a, 0xd9, 0x04, 0x26, 0xc0, 0x44, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03,
//! #         0x00, 0xf0, 0x3c, 0x48, 0x99, 0x20,
//! #     ],
//! #     1 << 20,
//! # )?;
//!
//! let mut dpb = Dpb::new(Late::Refuse);
//! dpb.configure(&Limits::new(&sps)?);
//! let mut out = Vec::new();
//! dpb.store(Picture { frame_num: 0, poc: 0, mark: Mark::Short }, Some("first"), &mut out)?;
//! dpb.flush(&mut out);
//! assert_eq!(out, ["first"]);
//! # Ok::<(), kodecs_h264::Error>(())
//! ```
#![forbid(unsafe_code)]

use std::fmt;
use std::panic::{RefUnwindSafe, UnwindSafe};

use crate::api;
use crate::syntax::{Error, Marking, Mmco, Modification, PicOrderCnt, SliceHeader, SliceType, Sps};

#[cfg(test)]
mod test;

/// The most frames a buffer holds: `max_dec_frame_buffering`, `MaxDpbFrames`, and
/// `max_num_ref_frames` are each at most 16 (A.3.1, E.2.1).
pub const MAX_FRAMES: usize = 16;

/// The longest reference picture list: `num_ref_idx_l0_active_minus1` is at most 31 (7.4.3).
pub const MAX_LIST: usize = 32;

/// The current picture takes a slot before a full buffer makes room for it.
const SLOTS: usize = MAX_FRAMES + 1;

/// What an SPS allows of the buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
	size: usize,
	references: usize,
	reorder: usize,
	max_frame_num: u32,
	/// Picture order count type 0, which gives inferred frames no count.
	lsb: bool,
}

impl Limits {
	/// The limits of `sps`: a buffer of `max_dec_frame_buffering` frames when the VUI gives it and
	/// otherwise of `MaxDpbFrames` (C.4.5.1, A.3.1), and never fewer than the references.
	///
	/// # Errors
	///
	/// [`Error::Level`] if a hand-built SPS exceeds what H.264 allows, which no parsed one does.
	pub fn new(sps: &Sps) -> Result<Self, Error> {
		if sps.log2_max_frame_num > 16 {
			return Err(Error::Level);
		}
		let restriction = sps.vui.as_ref().and_then(|vui| vui.restriction.as_ref());
		let references = usize::from(sps.max_num_ref_frames).max(1);
		let size = restriction.map_or(sps.max_dpb_frames, |it| it.max_dec_frame_buffering);
		let size = usize::from(size).max(references);
		if size > MAX_FRAMES {
			return Err(Error::Level);
		}
		// The intra profiles reorder nothing with constraint_set3_flag (E.2.1).
		let intra = matches!(sps.profile.value(), 44 | 86 | 100 | 110 | 122 | 244) && sps.constraint_flags & 0x10 != 0;
		let reorder = match restriction {
			// Output order is decoding order (8.2.1.3).
			_ if matches!(sps.pic_order_cnt, PicOrderCnt::Decode) => 0,
			Some(it) => usize::from(it.max_num_reorder_frames),
			None if intra => 0,
			None => size,
		};
		Ok(Self {
			size,
			references,
			reorder: reorder.min(size),
			max_frame_num: 1 << sps.log2_max_frame_num,
			lsb: matches!(sps.pic_order_cnt, PicOrderCnt::Lsb { .. }),
		})
	}

	/// The same with `frames` that may wait for output before one goes out, at most the buffer's
	/// size. By default this is `max_num_reorder_frames`, inferred as E.2.1 does when it is absent.
	#[must_use]
	pub fn with_reorder(self, frames: usize) -> Self {
		Self {
			reorder: frames.min(self.size),
			..self
		}
	}

	/// How many frames the buffer holds.
	pub fn size(&self) -> usize {
		self.size
	}

	/// How many of them may be references: `max_num_ref_frames`, and at least 1.
	pub fn references(&self) -> usize {
		self.references
	}

	/// How many frames may wait for output before one goes out.
	pub fn reorder(&self) -> usize {
		self.reorder
	}

	/// `MaxFrameNum`.
	pub fn max_frame_num(&self) -> u32 {
		self.max_frame_num
	}

	/// The `frame_num` of each frame to [`infer`](Dpb::infer) before a picture `frame_num` that
	/// follows the reference `previous` (8.2.5.2), in order.
	///
	/// Of a long gap this leaves out the middle. The first frames push every earlier short-term
	/// reference out, and then only the last ones stay.
	pub fn gap(&self, previous: u32, frame_num: u32) -> impl Iterator<Item = u32> + use<> {
		let max = u64::from(self.max_frame_num);
		let references = self.references as u64;
		let first = (u64::from(previous) + 1) % max;
		let missing = (u64::from(frame_num) % max + max - first) % max;
		let head = references.min(missing);
		let tail = missing.saturating_sub(references).max(head);
		(0..head)
			.chain(tail..missing)
			.map(move |step| ((first + step) % max) as u32)
	}
}

/// What to do with a picture that precedes one already output, as a stream does that reorders more
/// than it declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Late {
	/// Fail with [`Error::Order`] and never output it.
	Refuse,
	/// Output it out of order, and let one more frame wait from then on.
	Tolerate,
}

/// How a frame may be predicted from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
	/// Not at all.
	Unused,
	/// "Used for short-term reference".
	Short,
	/// "Used for long-term reference", with its `LongTermFrameIdx`.
	Long(u32),
}

/// A picture to [`store`](Dpb::store).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Picture {
	/// `frame_num`, or 0 after `memory_management_control_operation` 5 (7.4.3).
	pub frame_num: u32,
	/// `PicOrderCnt`, the lesser of its fields' counts (8-1), which are relative to each other
	/// after `memory_management_control_operation` 5 (8.2.1).
	pub poc: i32,
	/// What [`Dpb::mark`] returned, or [`Mark::Unused`] if `nal_ref_idc` is 0.
	pub mark: Mark,
}

/// A frame in the buffer.
#[derive(Debug)]
#[non_exhaustive]
pub struct Frame<'a, H> {
	/// `FrameNum`.
	pub frame_num: u32,
	/// `PicOrderCnt`.
	pub poc: i32,
	/// How it may be predicted from.
	pub mark: Mark,
	/// Not output yet.
	pub waiting: bool,
	/// `None` for a frame that no slice may predict from: one that a gap in `frame_num` implies
	/// (8.2.5.2), or that was stored without a handle.
	pub handle: Option<&'a H>,
}

impl<H> Clone for Frame<'_, H> {
	fn clone(&self) -> Self {
		*self
	}
}

impl<H> Copy for Frame<'_, H> {}

/// A reference picture list, with `None` past the frames the buffer holds.
pub type List<'a, H> = Vec<Option<Frame<'a, H>>>;

/// The decoded picture buffer of a stream of frames. See the [module](self).
pub struct Dpb<H> {
	/// Boxed like `handles`, as decoders hold one of these among smaller fields.
	core: Box<api::Core>,
	/// By slot. Every frame of `core` that has samples has one.
	handles: Box<[Option<H>; SLOTS]>,
	lsb: bool,
}

// `Core` is a plain value behind an `UnsafeCell`, which no shared reference writes to.
impl<H: UnwindSafe> UnwindSafe for Dpb<H> {}
impl<H: RefUnwindSafe> RefUnwindSafe for Dpb<H> {}

impl<H: Clone> Clone for Dpb<H> {
	fn clone(&self) -> Self {
		Self {
			core: Box::new(self.core.copy()),
			handles: self.handles.clone(),
			lsb: self.lsb,
		}
	}
}

impl<H: fmt::Debug> fmt::Debug for Dpb<H> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_list().entries(self.frames()).finish()
	}
}

impl<H> Dpb<H> {
	/// An empty buffer, which holds a single frame until [`configure`](Self::configure).
	pub fn new(late: Late) -> Self {
		Self {
			core: Box::new(api::Core::new(matches!(late, Late::Tolerate))),
			handles: Default::default(),
			lsb: false,
		}
	}

	/// Takes the limits of a sequence. Frames beyond them stay until later pictures push them out.
	///
	/// What [`Late::Tolerate`] learned of the stream's reordering stays too, also through
	/// [`clear`](Self::clear) and [`flush`](Self::flush).
	pub fn configure(&mut self, limits: &Limits) {
		let Limits {
			size,
			references,
			reorder,
			max_frame_num,
			lsb,
		} = *limits;
		let configured = self.core.configure(size, references, reorder, max_frame_num);
		debug_assert!(configured, "`Limits` has only what the buffer takes");
		self.lsb = lsb;
	}

	/// Forgets every frame without output, as for an IDR picture with
	/// `no_output_of_prior_pics_flag`.
	pub fn clear(&mut self) {
		self.core.clear();
		*self.handles = Default::default();
	}

	/// How many frames the buffer holds, for reference or output.
	pub fn len(&self) -> usize {
		self.core.len()
	}

	/// Whether it holds none.
	pub fn is_empty(&self) -> bool {
		self.len() == 0
	}

	/// How many frames beyond [`Limits::reorder`] wait for output, learned from the late pictures
	/// that [`Late::Tolerate`] let through.
	pub fn shortfall(&self) -> usize {
		self.core.shortfall()
	}

	/// The frames held, in decoding order. One that [`mark`](Self::mark) leaves unused stays until the
	/// next [`store`](Self::store).
	pub fn frames(&self) -> impl Iterator<Item = Frame<'_, H>> {
		(0..self.len()).filter_map(|index| Some(self.view(self.core.frame(index)?)))
	}

	fn view(&self, frame: api::Frame) -> Frame<'_, H> {
		Frame {
			frame_num: frame.frame_num,
			poc: frame.poc,
			mark: match frame.mark {
				api::Mark::Unused => Mark::Unused,
				api::Mark::Short => Mark::Short,
				api::Mark::Long(index) => Mark::Long(index),
			},
			waiting: frame.waiting,
			handle: self.handles[usize::from(frame.slot)].as_ref(),
		}
	}

	/// `RefPicList0` and `RefPicList1` of a slice (8.2.4) of the current picture, whose
	/// `PicOrderCnt` is `poc`. Each has as many entries as `header` makes active, which is none for
	/// a list the slice doesn't use.
	///
	/// # Errors
	///
	/// [`Error::Reference`] if a modification names a frame the buffer lacks or one without a
	/// handle, and [`Error::Range`] if there are more modifications than entries, or one is out of
	/// range.
	pub fn lists(&self, header: &SliceHeader, poc: i32) -> Result<[List<'_, H>; 2], Error> {
		let active = [header.num_ref_idx_l0_active, header.num_ref_idx_l1_active];
		let list = |kind, index: usize, modifications: &Option<Vec<Modification>>| {
			let current = api::Current {
				frame_num: header.frame_num,
				poc,
				lsb: self.lsb,
			};
			let modifications: Vec<_> = modifications
				.iter()
				.flatten()
				.map(|&Modification { idc, value }| api::DpbModification { idc, value })
				.collect();
			let active = usize::from(active[index]);
			let slots = self.core.list(kind, current, active, &modifications).map_err(error)?;
			let mut list = vec![None; active];
			for (entry, slot) in list.iter_mut().zip(listed(&slots)) {
				*entry = self.by_slot(slot).map(|frame| self.view(frame));
			}
			Ok(list)
		};
		Ok(match header.slice_type {
			SliceType::P | SliceType::Sp => [list(api::Kind::P, 0, &header.modification_l0)?, Vec::new()],
			SliceType::B => [
				list(api::Kind::Before, 0, &header.modification_l0)?,
				list(api::Kind::After, 1, &header.modification_l1)?,
			],
			SliceType::I | SliceType::Si => [Vec::new(), Vec::new()],
		})
	}

	fn by_slot(&self, slot: u8) -> Option<api::Frame> {
		(0..self.len())
			.filter_map(|index| self.core.frame(index))
			.find(|frame| frame.slot == slot)
	}

	/// Marks the references for the current picture `frame_num`, a reference itself, as its header
	/// says (8.2.5.1), and returns the mark to [`store`](Self::store) it with. After
	/// [`Mmco::ForgetAll`], [`flush`](Self::flush) before storing (C.4.4).
	///
	/// # Errors
	///
	/// [`Error::Reference`] if a command names a frame the buffer lacks, if one would make a
	/// frame without a handle long-term, or if the sliding window has only long-term frames, and
	/// [`Error::Range`] if a `long_term_frame_idx` is above `MaxLongTermFrameIdx`. The marks are
	/// then as they were.
	pub fn mark(&mut self, frame_num: u32, marking: &Marking) -> Result<Mark, Error> {
		self.mark_or_restore(frame_num, marking, false)
	}

	/// [`mark`](Self::mark) after a recovery point, where decoding started without the frames
	/// before it. Commands may name those, which changes nothing, but a missing frame still takes
	/// its `LongTermFrameIdx` from the one that has it.
	///
	/// # Errors
	///
	/// As [`mark`](Self::mark), other than for missing frames.
	pub fn mark_joined(&mut self, frame_num: u32, marking: &Marking) -> Result<Mark, Error> {
		self.mark_or_restore(frame_num, marking, true)
	}

	fn mark_or_restore(&mut self, frame_num: u32, marking: &Marking, joined: bool) -> Result<Mark, Error> {
		let before = self.core.copy();
		let marked = Self::mark_core(&mut self.core, frame_num, marking, joined);
		if marked.is_err() {
			*self.core = before;
		}
		marked.map_err(error)
	}

	fn mark_core(core: &mut api::Core, frame_num: u32, marking: &Marking, joined: bool) -> Result<Mark, api::Fault> {
		let ops = match marking {
			Marking::Idr(_, long) => {
				core.mark(frame_num, api::Operation::ForgetAll, joined)?;
				if !long {
					return Ok(Mark::Short);
				}
				core.mark(frame_num, api::Operation::MaxLong(1), joined)?;
				return Ok(Mark::Long(0));
			}
			Marking::Sliding => {
				core.slide(frame_num)?;
				return Ok(Mark::Short);
			}
			Marking::Adaptive(ops) => ops,
		};
		// CurrPicNum less the difference (8-39).
		let number = |difference: u32| i64::from(frame_num) - i64::from(difference) - 1;
		let mut mark = Mark::Short;
		for &op in ops {
			let op = match op {
				Mmco::ForgetShort(difference) => api::Operation::ForgetShort(number(difference)),
				Mmco::ForgetLong(index) => api::Operation::ForgetLong(index),
				Mmco::ShortToLong(difference, index) => api::Operation::ShortToLong(number(difference), index),
				Mmco::MaxLong(limit) => {
					if matches!(mark, Mark::Long(index) if index >= limit) {
						return Err(api::Fault::Range);
					}
					api::Operation::MaxLong(limit)
				}
				Mmco::ForgetAll => {
					mark = Mark::Short;
					api::Operation::ForgetAll
				}
				Mmco::CurrentToLong(index) => {
					mark = Mark::Long(index);
					api::Operation::CurrentToLong(index)
				}
			};
			core.mark(frame_num, op, joined)?;
		}
		Ok(mark)
	}

	/// Drops the handles of the frames that left.
	fn release(&mut self) {
		let mut held = [false; SLOTS];
		for frame in (0..self.len()).filter_map(|index| self.core.frame(index)) {
			held[usize::from(frame.slot)] = true;
		}
		for (handle, held) in self.handles.iter_mut().zip(held) {
			if !held {
				*handle = None;
			}
		}
	}
}

impl<H: Clone> Dpb<H> {
	/// Appends to `out` every picture waiting for output, in order, and forgets every frame, as for
	/// an IDR picture, `memory_management_control_operation` 5, or the end of a stream (C.4.4).
	pub fn flush(&mut self, out: &mut Vec<H>) {
		let slots = self.core.flush();
		self.output(&slots, out);
	}

	/// Stores the frame `frame_num` that a gap implies (8.2.5.2), which slides the window. It
	/// takes the place of a short-term frame with its number, which the stream released in a picture
	/// that is lost, as no two may share theirs (7.4.3). `poc` is its `PicOrderCnt` under picture order count types 1 and 2, and unused under type 0. Appends
	/// to `out` the pictures this pushes out.
	///
	/// # Errors
	///
	/// [`Error::Reference`] if every reference is long-term, so that the window has none to drop.
	pub fn infer(&mut self, frame_num: u32, poc: i32, out: &mut Vec<H>) -> Result<(), Error> {
		self.core.slide_gap(frame_num).map_err(error)?;
		let mark = Mark::Short;
		self.store(Picture { frame_num, poc, mark }, None, out)
	}

	/// Stores the current picture once it is decoded and the references are marked (C.4.5), and
	/// appends to `out` the pictures now due, in output order, which may include this one.
	///
	/// Without a `handle` it is a reference that no slice may predict from, and never output.
	///
	/// # Errors
	///
	/// [`Error::Reference`] if the buffer already has as many references as it may or a short-term
	/// one with the same `frame_num`, or the picture is neither a reference nor has a handle, and [`Error::Range`] if its `LongTermFrameIdx` is above
	/// `MaxLongTermFrameIdx`. The picture is then not stored.
	///
	/// [`Error::Order`] under [`Late::Refuse`] if the picture precedes one already output. It is then
	/// never output, but a reference is still stored.
	pub fn store(&mut self, picture: Picture, handle: Option<H>, out: &mut Vec<H>) -> Result<(), Error> {
		let Picture { frame_num, poc, mark } = picture;
		let picture = api::Picture {
			frame_num,
			poc,
			mark: match mark {
				Mark::Unused => api::Mark::Unused,
				Mark::Short => api::Mark::Short,
				Mark::Long(index) => api::Mark::Long(index),
			},
			exists: handle.is_some(),
		};
		self.handles[usize::from(self.core.vacant())] = handle;
		let (slots, stored) = self.core.store(picture);
		self.output(&slots, out);
		stored.map_err(error)
	}

	fn output(&mut self, slots: &api::Slots, out: &mut Vec<H>) {
		out.extend(listed(slots).filter_map(|slot| self.handles[usize::from(slot)].clone()));
		self.release();
	}
}

/// The first `len` slots, in order.
fn listed(list: &api::Slots) -> impl Iterator<Item = u8> + '_ {
	list.slots[..list.len].iter().copied()
}

fn error(fault: api::Fault) -> Error {
	match fault {
		api::Fault::Reference => Error::Reference,
		api::Fault::Range => Error::Range,
		api::Fault::Order => Error::Order,
	}
}
