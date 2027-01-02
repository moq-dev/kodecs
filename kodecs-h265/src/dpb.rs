//! The H.265 decoded picture buffer from 8.3.2, 8.3.4 and C.5.2.
//!
//! The Rattle core holds all picture-management state and transitions. This thin
//! generic shell owns caller-provided Rust handles `H` by slot and delegates every
//! state transition to `api::Core`.

#![forbid(unsafe_code)]

use std::fmt;

use crate::{SliceHeader, Sps, api};

#[cfg(test)]
mod test;

pub use api::Fault as Error;
pub use api::Reference;

/// The most frames a conforming H.265 DPB stores (A.4.2).
pub const MAX_FRAMES: usize = 16;
/// The largest active reference list in the syntax (7.4.7).
pub const MAX_LIST: usize = 32;
const SLOTS: usize = MAX_FRAMES + 1;

/// The five sets in 8.3.2, by DPB slot. A missing picture is `None`, so an intra picture, or a
/// slice that does not activate that entry, can continue after packet loss.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RefPicSet {
	/// `RefPicSetStCurrBefore`.
	pub st_curr_before: Vec<Option<u8>>,
	/// `RefPicSetStCurrAfter`.
	pub st_curr_after: Vec<Option<u8>>,
	/// `RefPicSetStFoll`.
	pub st_foll: Vec<Option<u8>>,
	/// `RefPicSetLtCurr`.
	pub lt_curr: Vec<Option<u8>>,
	/// `RefPicSetLtFoll`.
	pub lt_foll: Vec<Option<u8>>,
}

impl RefPicSet {
	fn to_core(&self) -> Result<api::RefPicSet, Error> {
		let set = |all: &[Option<u8>]| {
			let mut slots = [None; MAX_FRAMES];
			slots.get_mut(..all.len()).ok_or(Error::Range)?.copy_from_slice(all);
			Ok(api::RefSet { len: all.len(), slots })
		};
		Ok(api::RefPicSet {
			st_curr_before: set(&self.st_curr_before)?,
			st_curr_after: set(&self.st_curr_after)?,
			st_foll: set(&self.st_foll)?,
			lt_curr: set(&self.lt_curr)?,
			lt_foll: set(&self.lt_foll)?,
		})
	}

	fn from_core(rps: &api::RefPicSet) -> Self {
		let list = |set: &api::RefSet| set.slots[..set.len].to_vec();
		Self {
			st_curr_before: list(&rps.st_curr_before),
			st_curr_after: list(&rps.st_curr_after),
			st_foll: list(&rps.st_foll),
			lt_curr: list(&rps.lt_curr),
			lt_foll: list(&rps.lt_foll),
		}
	}
}

/// A picture submitted to [`Dpb::store_picture`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Picture {
	/// The VCL NAL unit type that began the picture.
	pub nalu_type: u8,
	/// `NoRaslOutputFlag` derived for the picture.
	pub no_rasl_output_flag: bool,
	/// The derived `PicOrderCntVal`.
	pub pic_order_cnt_val: i32,
	/// `NoOutputOfPriorPicsFlag` derived for the picture.
	pub no_output_of_prior_pics_flag: bool,
	/// Whether `pic_output_flag` requests output.
	pub pic_output_flag: bool,
	/// The short-term RPS syntax size copied into VA's picture parameters.
	pub short_term_ref_pic_set_size_bits: u32,
}

/// A picture and its caller-owned backend handle.
#[derive(Clone, Debug)]
pub struct Entry<H> {
	/// The DPB slot. It is stable while the entry remains in the buffer.
	pub slot: u8,
	/// `PicOrderCntVal`.
	pub poc: i32,
	/// How the picture may be used for prediction.
	pub reference: Reference,
	/// The caller-owned handle.
	pub handle: H,
}

/// A borrowed view of a frame in the buffer.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct Frame<'a, H> {
	/// The DPB slot.
	pub slot: u8,
	/// `PicOrderCntVal`.
	pub poc: i32,
	/// How the picture may be used for prediction.
	pub reference: Reference,
	/// Whether it still awaits output.
	pub waiting: bool,
	/// The backend handle, when this is a decoded picture rather than a slotless gap.
	pub handle: Option<&'a H>,
}

impl fmt::Display for Error {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(match self {
			Self::MissingReference => "missing H.265 reference picture",
			Self::Range => "H.265 DPB value is out of range",
			Self::Capacity => "H.265 DPB is full",
		})
	}
}

impl std::error::Error for Error {}

/// The H.265 decoded picture buffer. Handles are moved by slot and never
/// inspected by the proven state machine.
pub struct Dpb<H> {
	core: Box<api::Core>,
	handles: Box<[Option<H>; SLOTS]>,
}

impl<H: Clone> Clone for Dpb<H> {
	fn clone(&self) -> Self {
		Self {
			core: Box::new(self.core.copy()),
			handles: self.handles.clone(),
		}
	}
}

impl<H: fmt::Debug + Clone> fmt::Debug for Dpb<H> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_list().entries(self.entries()).finish()
	}
}

impl<H> Dpb<H> {
	/// Creates an empty, one-slot buffer. [`Self::configure`] selects the SPS limits.
	pub fn new() -> Self {
		Self {
			core: Box::new(api::Core::new()),
			handles: Default::default(),
		}
	}

	/// Applies the storage, buffering, reorder and latency limits of an SPS.
	/// `storage` is the caller's bounded surface-pool ceiling.
	pub fn configure(&mut self, storage: usize, sps: &Sps) -> Result<(), Error> {
		self.core.configure_sps(storage, sps)
	}

	/// Returns a copy suitable for rollback before a picture begins.
	pub fn snapshot(&self) -> Self
	where
		H: Clone,
	{
		self.clone()
	}

	/// Forgets every picture without output.
	pub fn clear(&mut self) {
		self.core.clear();
		*self.handles = Default::default();
	}

	/// Number of pictures held for reference or output.
	pub fn len(&self) -> usize {
		self.core.len()
	}

	pub fn is_empty(&self) -> bool {
		self.len() == 0
	}

	/// All frames in decoding order.
	pub fn frames(&self) -> impl Iterator<Item = Frame<'_, H>> {
		(0..self.len()).filter_map(|index| {
			self.core.frame(index).map(|frame| Frame {
				slot: frame.slot,
				poc: frame.poc,
				reference: frame.reference,
				waiting: frame.waiting,
				handle: self.handles[usize::from(frame.slot)].as_ref(),
			})
		})
	}

	fn entry(&self, frame: api::Frame) -> Option<Entry<H>>
	where
		H: Clone,
	{
		self.handles[usize::from(frame.slot)]
			.as_ref()
			.cloned()
			.map(|handle| Entry {
				slot: frame.slot,
				poc: frame.poc,
				reference: frame.reference,
				handle,
			})
	}

	fn collect_frames(&self, list: &api::FrameList) -> Vec<Entry<H>>
	where
		H: Clone,
	{
		list.frames[..list.len]
			.iter()
			.filter_map(|&frame| self.entry(frame))
			.collect()
	}

	/// All pictures held by the DPB. A missing handle is omitted.
	pub fn entries(&self) -> Vec<Entry<H>>
	where
		H: Clone,
	{
		(0..self.len())
			.filter_map(|index| self.core.frame(index).and_then(|frame| self.entry(frame)))
			.collect()
	}

	/// All pictures currently marked as references.
	pub fn references(&self) -> Vec<Entry<H>>
	where
		H: Clone,
	{
		self.entries()
			.into_iter()
			.filter(|entry| entry.reference != Reference::Unused)
			.collect()
	}

	/// Applies 8.3.2 and C.5.2.2 before allocating a picture.
	pub fn prepare_picture(
		&mut self,
		picture: Picture,
		poc: crate::PocOutput,
		header: &SliceHeader,
		sps: &Sps,
	) -> Result<(RefPicSet, Vec<Entry<H>>), Error>
	where
		H: Clone,
	{
		let (rps, frames) = self.core.prepare_sps(picture.nalu_type, poc, header, sps)?;
		let output = self.collect_frames(&frames);
		self.release();
		Ok((RefPicSet::from_core(&rps), output))
	}

	pub fn should_skip_rasl(&self, nalu_type: u8) -> bool {
		self.core.should_skip_rasl(nalu_type)
	}

	/// Flushes any output left after a lost IRAP and keeps subsequent RASL
	/// pictures out of prediction until the next clean restart.
	pub fn lose_irap(&mut self) -> Vec<Entry<H>>
	where
		H: Clone,
	{
		let frames = self.core.lose_irap_frames();
		let output = self.collect_frames(&frames);
		self.release();
		output
	}

	/// Outputs every waiting picture in monotonic POC order and forgets all
	/// remaining DPB state.
	pub fn drain(&mut self) -> Vec<Entry<H>>
	where
		H: Clone,
	{
		let frames = self.core.flush_frames();
		let output = self.collect_frames(&frames);
		self.release();
		output
	}

	/// Builds RefPicList0 and RefPicList1, retaining absent entries for the
	/// caller to classify as a missing active reference.
	pub fn lists(&self, rps: &RefPicSet, header: &SliceHeader) -> Result<[Vec<Option<Entry<H>>>; 2], Error>
	where
		H: Clone,
	{
		let lists = self.core.lists(&rps.to_core()?, header)?;
		Ok(lists.map(|list| {
			list.slots[..list.len]
				.iter()
				.copied()
				.map(|slot| self.core.frame_by_slot(slot).and_then(|frame| self.entry(frame)))
				.collect()
		}))
	}

	fn release(&mut self) {
		let held = self.core.held_mask();
		for (slot, handle) in self.handles.iter_mut().enumerate() {
			if held & (1u32 << slot) == 0 {
				*handle = None;
			}
		}
	}

	#[cfg(test)]
	pub(crate) fn mark_rps(&mut self, rps: &RefPicSet) {
		self.core
			.mark_rps(&rps.to_core().expect("a test's sets fit the buffer"));
		self.release();
	}

	#[cfg(test)]
	pub(crate) fn needs_bumping(&self, _sps: &Sps) -> bool {
		self.core.needs_bumping()
	}

	#[cfg(test)]
	pub(crate) fn bump(&mut self, _flush: bool) -> Option<Entry<H>>
	where
		H: Clone,
	{
		let frame = self.core.bump_frame()?;
		let entry = self.entry(frame);
		self.release();
		entry
	}
}

impl<H> Default for Dpb<H> {
	fn default() -> Self {
		Self::new()
	}
}

impl<H: Clone> Dpb<H> {
	/// Stores a decoded picture and returns every picture immediately bumped by
	/// its reorder and latency limits, in the core's output order.
	pub fn store_picture(&mut self, picture: Picture, handle: H) -> Result<Vec<Entry<H>>, Error> {
		let (slot, frames) = self
			.core
			.store_frames(picture.pic_order_cnt_val, picture.pic_output_flag)?;
		self.handles[usize::from(slot)] = Some(handle);
		let output = self.collect_frames(&frames);
		self.release();
		Ok(output)
	}
}
