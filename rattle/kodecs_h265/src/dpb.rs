//! The H.265 decoded picture buffer from 8.3.2, 8.3.4 and C.5.2.
//!
//! The Rattle core holds only bounded picture-management state. This shell
//! owns caller-provided handles, moves them by slot, and exposes no interior
//! mutability or unsafe code.

#![forbid(unsafe_code)]

use std::fmt;
use std::panic::{RefUnwindSafe, UnwindSafe};

use crate::{SliceHeader, Sps, api};

#[cfg(test)]
mod test;

pub use api::{RefPicSet, Reference};

/// The most frames a conforming H.265 DPB stores (A.4.2).
pub const MAX_FRAMES: usize = 16;
/// The largest active reference list in the syntax (7.4.7).
pub const MAX_LIST: usize = 32;
const SLOTS: usize = MAX_FRAMES + 1;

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

/// An operation failed because the stream named a missing or invalid picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
	/// A selected reference is absent from the DPB.
	MissingReference,
	/// A list modification or parameter exceeds the bounded syntax.
	Range,
	/// The DPB cannot admit another reference picture.
	Capacity,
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
	core: api::Core,
	handles: Box<[Option<H>; SLOTS]>,
}

impl<H: UnwindSafe> UnwindSafe for Dpb<H> {}
impl<H: RefUnwindSafe> RefUnwindSafe for Dpb<H> {}

impl<H: Clone> Clone for Dpb<H> {
	fn clone(&self) -> Self {
		Self {
			core: self.core.copy(),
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
			core: api::Core::new(),
			handles: Default::default(),
		}
	}

	/// Applies the storage, buffering, reorder and latency limits of an SPS.
	/// `storage` is the caller's bounded surface-pool ceiling.
	pub fn configure(&mut self, storage: usize, sps: &Sps) -> Result<(), Error> {
		let highest = usize::from(sps.max_sub_layers_minus1);
		if highest >= 7 {
			return Err(Error::Range);
		}
		let buffering = usize::from(sps.max_dec_pic_buffering_minus1[highest]) + 1;
		let reorder = usize::from(sps.max_num_reorder_pics[highest]);
		if buffering > MAX_FRAMES || reorder >= buffering || storage == 0 || storage > MAX_FRAMES {
			return Err(Error::Range);
		}
		self.core.configure(storage, sps.clone()).map_err(error)?;
		Ok(())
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

	fn view(&self, frame: api::Frame) -> Frame<'_, H> {
		Frame {
			slot: frame.slot,
			poc: frame.poc,
			reference: frame.reference,
			waiting: frame.waiting,
			handle: self.handles[usize::from(frame.slot)].as_ref(),
		}
	}

	/// All frames in decoding order.
	pub fn frames(&self) -> impl Iterator<Item = Frame<'_, H>> {
		(0..self.len()).filter_map(|index| self.core.frame(index).map(|frame| self.view(frame)))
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

	/// Applies 8.3.2 and C.5.2.2 before allocating a picture. Handles are
	/// resolved against the pre-transition slot map before the core releases
	/// any frame, preserving every output slot and its order.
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
		let before = self.entries();
		let mut slots = Vec::new();
		let rps = self
			.core
			.prepare(picture.nalu_type, poc, header, sps.clone(), &mut slots)
			.map_err(error)?;
		let output = slots
			.into_iter()
			.filter_map(|slot| before.iter().find(|entry| entry.slot == slot).cloned())
			.collect();
		self.release();
		Ok((rps, output))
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
		let before = self.entries();
		let mut slots = Vec::new();
		self.core.lost_irap(&mut slots);
		let output = slots
			.into_iter()
			.filter_map(|slot| before.iter().find(|entry| entry.slot == slot).cloned())
			.collect();
		self.release();
		output
	}

	/// Outputs every waiting picture in monotonic POC order and forgets all
	/// remaining DPB state.
	pub fn drain(&mut self) -> Vec<Entry<H>>
	where
		H: Clone,
	{
		let before = self.entries();
		let mut slots = Vec::new();
		self.core.flush(&mut slots);
		let output = slots
			.into_iter()
			.filter_map(|slot| before.iter().find(|entry| entry.slot == slot).cloned())
			.collect();
		self.release();
		output
	}

	/// Builds RefPicList0 and RefPicList1, retaining absent entries for the
	/// caller to classify as a missing active reference.
	pub fn lists(&self, rps: &RefPicSet, header: &SliceHeader) -> Result<[Vec<Option<Entry<H>>>; 2], Error>
	where
		H: Clone,
	{
		let lists = self.core.lists(rps.clone(), header).map_err(error)?;
		Ok(lists.map(|list| {
			list.into_iter()
				.map(|slot| self.core_frame(slot).and_then(|frame| self.entry(frame)))
				.collect()
		}))
	}

	fn core_frame(&self, slot: u8) -> Option<api::Frame> {
		(0..self.len())
			.filter_map(|index| self.core.frame(index))
			.find(|frame| frame.slot == slot)
	}

	fn release(&mut self) {
		let mut held = [false; SLOTS];
		for index in 0..self.len() {
			if let Some(frame) = self.core.frame(index) {
				held[usize::from(frame.slot)] = true;
			}
		}
		for (handle, keep) in self.handles.iter_mut().zip(held) {
			if !keep {
				*handle = None;
			}
		}
	}

	#[cfg(test)]
	pub(crate) fn mark_rps(&mut self, rps: &RefPicSet) {
		self.core.mark_rps(rps.clone());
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
		let before = self.entries();
		let mut slots = Vec::new();
		if !self.core.bump(&mut slots) {
			return None;
		}
		let entry = slots
			.into_iter()
			.filter_map(|slot| before.iter().find(|entry| entry.slot == slot).cloned())
			.next();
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
		let before = self.entries();
		let mut slots = Vec::new();
		let slot = self
			.core
			.store(picture.pic_order_cnt_val, picture.pic_output_flag, &mut slots)
			.map_err(error);
		let slot = slot?;
		self.handles[usize::from(slot)] = Some(handle.clone());
		let current = Entry {
			slot,
			poc: picture.pic_order_cnt_val,
			reference: Reference::ShortTerm,
			handle,
		};
		let output = slots
			.into_iter()
			.filter_map(|slot| {
				if slot == current.slot {
					Some(current.clone())
				} else {
					before.iter().find(|entry| entry.slot == slot).cloned()
				}
			})
			.collect();
		self.release();
		Ok(output)
	}
}

fn error(fault: api::Fault) -> Error {
	match fault {
		api::Fault::MissingReference => Error::MissingReference,
		api::Fault::Range => Error::Range,
		api::Fault::Capacity => Error::Capacity,
	}
}
