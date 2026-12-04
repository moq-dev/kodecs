//! The decoded picture buffer: reference marking (8.2.5), reference list construction (8.2.4),
//! and output in picture order (C.4), for frames.
//!
//! Every command a stream sends names pictures by number; one naming a picture the buffer
//! doesn't hold, or reordering to an index past the list, is an error rather than concealed.

use std::sync::Arc;

use super::picture::Picture;
use crate::syntax::{Error, Mmco, Modification};

/// A frame the buffer holds.
#[derive(Debug, Clone)]
pub struct Frame {
	/// The samples, or `None` for a frame a gap in `frame_num` implies, which no slice may
	/// predict from (8.2.5.2).
	pub pic: Option<Arc<Picture>>,
	/// A number no other picture of the stream shares.
	pub id: u64,
	/// `FrameNum`.
	pub frame_num: u32,
	/// `LongTermFrameIdx`, once marked long-term.
	pub long_term: Option<u32>,
	/// Marked "used for reference", short- or long-term.
	pub reference: bool,
	/// Waiting for output.
	pub output: bool,
	/// `PicOrderCnt`.
	pub poc: i32,
}

/// One entry of a reference picture list: the picture and its id.
#[derive(Debug, Clone)]
pub struct Ref {
	/// The samples.
	pub pic: Arc<Picture>,
	/// The frame's id, which the deblocking filter compares.
	pub id: u64,
}

/// The decoded picture buffer.
#[derive(Debug, Default)]
pub struct Dpb {
	/// The frames held for reference or output, at most the buffer's size.
	frames: Vec<Frame>,
	/// `MaxLongTermFrameIdx`, `None` for "no long-term frame indices".
	max_long_term: Option<u32>,
}

/// What marking needs to know about the current picture.
#[derive(Debug, Clone, Copy)]
pub struct Current {
	/// `frame_num`.
	pub frame_num: u32,
	/// `MaxFrameNum`.
	pub max_frame_num: u32,
	/// `Max(max_num_ref_frames, 1)`.
	pub max_refs: usize,
}

impl Current {
	/// `FrameNumWrap` of a short-term frame (8-27): its `FrameNum`, less `MaxFrameNum` when
	/// larger than the current picture's.
	fn wrap(&self, frame_num: u32) -> i64 {
		if frame_num > self.frame_num {
			i64::from(frame_num) - i64::from(self.max_frame_num)
		} else {
			frame_num.into()
		}
	}
}

impl Dpb {
	/// Forgets every frame without output, as on an error.
	pub fn clear(&mut self) {
		self.frames.clear();
		self.max_long_term = None;
	}

	/// Short-term reference frames.
	fn short(&self) -> impl Iterator<Item = (usize, &Frame)> {
		self.frames
			.iter()
			.enumerate()
			.filter(|(_, f)| f.reference && f.long_term.is_none())
	}

	/// Long-term reference frames.
	fn long(&self) -> impl Iterator<Item = (usize, &Frame)> {
		self.frames
			.iter()
			.enumerate()
			.filter(|(_, f)| f.reference && f.long_term.is_some())
	}

	/// The reference frames, short- and long-term.
	fn references(&self) -> usize {
		self.frames.iter().filter(|f| f.reference).count()
	}

	/// `RefPicList0` of a P slice of the current picture (8.2.4.2.1, 8.2.4.3): `active` entries,
	/// `None` past the frames the buffer holds.
	pub fn list0(
		&self,
		cur: &Current,
		active: usize,
		mods: Option<&[Modification]>,
	) -> Result<Vec<Option<usize>>, Error> {
		// Short-term frames by descending PicNum, then long-term ones by ascending LongTermPicNum.
		let mut short: Vec<(i64, usize)> = self.short().map(|(i, f)| (cur.wrap(f.frame_num), i)).collect();
		short.sort_by_key(|&(num, _)| std::cmp::Reverse(num));
		let mut long: Vec<(u32, usize)> = self.long().map(|(i, f)| (f.long_term.unwrap_or(0), i)).collect();
		long.sort_by_key(|&(idx, _)| idx);
		let mut list: Vec<Option<usize>> = short
			.iter()
			.map(|&(_, i)| Some(i))
			.chain(long.iter().map(|&(_, i)| Some(i)))
			.collect();
		// Entries past `active` are discarded (8.2.4.2), then one spare entry is added, which the
		// modification process shifts into and drops (8.2.4.3).
		list.truncate(active);
		list.resize(active + 1, None);

		if let Some(mods) = mods {
			let max_pic_num = i64::from(cur.max_frame_num);
			let curr_pic_num = i64::from(cur.frame_num);
			let mut pred = curr_pic_num;
			for (index, m) in mods.iter().enumerate() {
				if index >= active {
					return Err(Error::Range);
				}
				let target = match m.idc {
					0 | 1 => {
						let diff = i64::from(m.value) + 1;
						let mut no_wrap = if m.idc == 0 { pred - diff } else { pred + diff };
						if no_wrap < 0 {
							no_wrap += max_pic_num;
						} else if no_wrap >= max_pic_num {
							no_wrap -= max_pic_num;
						}
						pred = no_wrap;
						let pic_num = if no_wrap > curr_pic_num {
							no_wrap - max_pic_num
						} else {
							no_wrap
						};
						let found = self.short().find(|(_, f)| cur.wrap(f.frame_num) == pic_num);
						let Some((i, _)) = found else {
							return Err(Error::Reference);
						};
						(i, pic_num, false)
					}
					_ => {
						let found = self.long().find(|(_, f)| f.long_term == Some(m.value));
						let Some((i, _)) = found else {
							return Err(Error::Reference);
						};
						(i, i64::from(m.value), true)
					}
				};
				let (frame, num, long) = target;
				// Insert at `index`, then drop the later duplicate of the same picture.
				list.insert(index, Some(frame));
				list.truncate(active + 1);
				let mut write = index + 1;
				for read in index + 1..list.len() {
					let same = list[read].is_some_and(|i| {
						let f = &self.frames[i];
						if long {
							f.long_term.map(i64::from) == Some(num)
						} else {
							f.long_term.is_none() && cur.wrap(f.frame_num) == num
						}
					});
					if !same {
						list[write] = list[read];
						write += 1;
					}
				}
				for slot in &mut list[write..] {
					*slot = None;
				}
			}
		}
		list.truncate(active);
		Ok(list)
	}

	/// The picture of entry `i` of a list [`list0`](Self::list0) built, unless a gap in
	/// `frame_num` implied it.
	pub fn get(&self, i: usize) -> Option<Ref> {
		let frame = &self.frames[i];
		Some(Ref {
			pic: frame.pic.clone()?,
			id: frame.id,
		})
	}

	/// Marks frames for the gap before `frame_num` (8.2.5.2): each missing number becomes a
	/// short-term frame with no samples, through the sliding window. Returns the frames to
	/// output that storing them bumped.
	pub fn fill_gap(
		&mut self,
		prev_ref_frame_num: u32,
		cur: &Current,
		size: usize,
		id: &mut u64,
		out: &mut Vec<Arc<Picture>>,
	) -> Result<(), Error> {
		let mut num = (prev_ref_frame_num + 1) % cur.max_frame_num;
		while num != cur.frame_num {
			let gap = Current { frame_num: num, ..*cur };
			self.sliding_window(&gap)?;
			*id += 1;
			self.store(
				Frame {
					pic: None,
					id: *id,
					frame_num: num,
					long_term: None,
					reference: true,
					output: false,
					poc: 0,
				},
				size,
				out,
			)?;
			num = (num + 1) % cur.max_frame_num;
		}
		Ok(())
	}

	/// The sliding window (8.2.5.3): with the buffer's references full, the short-term frame with
	/// the smallest `FrameNumWrap` stops being a reference.
	fn sliding_window(&mut self, cur: &Current) -> Result<(), Error> {
		if self.references() < cur.max_refs {
			return Ok(());
		}
		let oldest = self.short().min_by_key(|(_, f)| cur.wrap(f.frame_num)).map(|(i, _)| i);
		let Some(i) = oldest else {
			// Every reference is long-term, so the window has nothing to drop (8.2.5.3).
			return Err(Error::Reference);
		};
		self.frames[i].reference = false;
		Ok(())
	}

	/// Marks the references after decoding a reference picture (8.2.5.1), returning whether the
	/// current picture is long-term and at which index. `ops` is `None` for the sliding window.
	pub fn mark(&mut self, cur: &Current, idr: Option<bool>, ops: Option<&[Mmco]>) -> Result<Option<u32>, Error> {
		if let Some(long_term) = idr {
			for f in &mut self.frames {
				f.reference = false;
				f.long_term = None;
			}
			self.max_long_term = long_term.then_some(0);
			return Ok(long_term.then_some(0));
		}
		let Some(ops) = ops else {
			self.sliding_window(cur)?;
			return Ok(None);
		};
		let curr_pic_num = i64::from(cur.frame_num);
		let mut current_long = None;
		for &op in ops {
			match op {
				Mmco::ForgetShort(diff) => {
					let i = self.short_by_pic_num(cur, curr_pic_num - i64::from(diff) - 1)?;
					self.frames[i].reference = false;
				}
				Mmco::ForgetLong(num) => {
					let i = self.long_by_index(num)?;
					self.frames[i].reference = false;
					self.frames[i].long_term = None;
				}
				Mmco::ShortToLong(diff, idx) => {
					let i = self.short_by_pic_num(cur, curr_pic_num - i64::from(diff) - 1)?;
					self.check_long_index(idx)?;
					self.forget_long_index(idx);
					self.frames[i].long_term = Some(idx);
				}
				Mmco::MaxLong(plus1) => {
					self.max_long_term = plus1.checked_sub(1);
					for f in &mut self.frames {
						if f.long_term.is_some_and(|idx| plus1 == 0 || idx > plus1 - 1) {
							f.reference = false;
							f.long_term = None;
						}
					}
				}
				Mmco::ForgetAll => {
					for f in &mut self.frames {
						f.reference = false;
						f.long_term = None;
					}
					self.max_long_term = None;
					current_long = None;
				}
				Mmco::CurrentToLong(idx) => {
					self.check_long_index(idx)?;
					self.forget_long_index(idx);
					current_long = Some(idx);
				}
			}
		}
		Ok(current_long)
	}

	/// The short-term frame whose `PicNum` is `pic_num`.
	fn short_by_pic_num(&self, cur: &Current, pic_num: i64) -> Result<usize, Error> {
		self.short()
			.find(|(_, f)| cur.wrap(f.frame_num) == pic_num)
			.map(|(i, _)| i)
			.ok_or(Error::Reference)
	}

	/// The long-term frame whose `LongTermPicNum` is `num`.
	fn long_by_index(&self, num: u32) -> Result<usize, Error> {
		self.long()
			.find(|(_, f)| f.long_term == Some(num))
			.map(|(i, _)| i)
			.ok_or(Error::Reference)
	}

	/// A `long_term_frame_idx` must not exceed `MaxLongTermFrameIdx` (7.4.3.3).
	fn check_long_index(&self, idx: u32) -> Result<(), Error> {
		match self.max_long_term {
			Some(max) if idx <= max => Ok(()),
			_ => Err(Error::Reference),
		}
	}

	/// Unmarks the long-term frame at `idx`, which another frame is taking.
	fn forget_long_index(&mut self, idx: u32) {
		for f in &mut self.frames {
			if f.long_term == Some(idx) {
				f.reference = false;
				f.long_term = None;
			}
		}
	}

	/// Checks that the references fit `max_num_ref_frames` once the current picture joins them
	/// (8.2.5.4's constraint).
	pub fn check_references(&self, cur: &Current, current: bool) -> Result<(), Error> {
		if self.references() + usize::from(current) > cur.max_refs {
			return Err(Error::Reference);
		}
		Ok(())
	}

	/// Drops frames neither referenced nor waiting for output.
	fn prune(&mut self) {
		self.frames.retain(|f| f.reference || f.output);
	}

	/// Outputs the frame waiting with the smallest `PicOrderCnt` (C.4.5.3), if any.
	pub fn bump(&mut self) -> Option<Arc<Picture>> {
		let (i, _) = self
			.frames
			.iter()
			.enumerate()
			.filter(|(_, f)| f.output)
			.min_by_key(|(_, f)| f.poc)?;
		self.frames[i].output = false;
		// Only frames with samples wait for output.
		let pic = self.frames[i].pic.clone();
		self.prune();
		pic
	}

	/// Outputs every frame waiting, in order, and forgets the rest, as an IDR picture or
	/// `memory_management_control_operation` 5 does (C.4.4).
	pub fn flush(&mut self, out: &mut Vec<Arc<Picture>>) {
		while let Some(pic) = self.bump() {
			out.push(pic);
		}
		self.prune();
	}

	/// Stores the current picture once decoded and marked (C.4.5.1, C.4.5.2), bumping frames out
	/// while the buffer of `size` frames is full.
	pub fn store(&mut self, frame: Frame, size: usize, out: &mut Vec<Arc<Picture>>) -> Result<(), Error> {
		self.prune();
		// A non-reference picture ahead of everything waiting goes straight out (C.4.5.2).
		if !frame.reference
			&& self.frames.len() >= size
			&& self.frames.iter().filter(|f| f.output).all(|f| f.poc > frame.poc)
		{
			out.extend(frame.pic);
			return Ok(());
		}
		while self.frames.len() >= size {
			// With nothing left to output, every frame is a reference: the stream holds more
			// references than its buffer.
			out.push(self.bump().ok_or(Error::Reference)?);
		}
		self.frames.push(frame);
		Ok(())
	}
}
