//! Inter prediction from the pictures of a [`Dpb`](crate::dpb::Dpb).

use std::sync::Arc;

use super::{CodingTreeUnit, Picture};
use crate::dpb::{Entry, Reference};
use crate::{ParseError, SliceHeader, api};

/// The most pictures in a reference picture list (7.4.7.1).
const MAX_ACTIVE: usize = 16;

/// The samples of a decoded picture, and the motion vectors that later pictures take from it.
pub(crate) struct Frame(pub(super) api::InterFrame);

impl Frame {
	/// Allocates the frame of `picture`, whose `PicOrderCntVal` is `poc`.
	pub fn new(picture: &Picture, poc: i32) -> Result<Self, ParseError> {
		api::frame(&picture.0, poc).map(Self)
	}

	/// Where the top left sample of luma, or of a plane of chroma, is in its bytes, and how far apart their rows start.
	pub fn layout(&self, chroma: bool) -> (usize, usize) {
		let layout = self.0.layout(chroma);
		let (stride, padding) = (layout.stride() as usize, layout.padding() as usize);
		(padding * stride + padding, stride)
	}

	/// The bytes of luma, Cb or Cr, padding included.
	pub fn plane(&self, component: u8) -> &[u8] {
		self.0.component(component)
	}

	/// The same, to write.
	#[cfg(any(test, fuzzing))]
	pub fn plane_mut(&mut self, component: u8) -> &mut [u8] {
		self.0.component_mut(component)
	}

	/// Pads the finished picture. Predicting from it is an error before that, or once it changes again.
	pub fn extend(&mut self) {
		self.0.extend();
	}
}

/// What a slice predicts from, forwarding directly to the shipped [`api::SliceRefs`] and
/// [`api::Inter::predict_ctu`] path.
pub(crate) struct References {
	pub(super) refs: api::SliceRefs,
	frames: [Option<Arc<Frame>>; 17],
}

impl References {
	/// `header` is that of an independent slice segment of `picture`, whose `PicOrderCntVal` is `poc`, and `lists` is what
	/// [`Dpb::lists`](crate::dpb::Dpb::lists) builds for it. The dependent segments that follow share them.
	pub fn new(
		picture: &Picture,
		header: &SliceHeader,
		poc: i32,
		lists: [Vec<Option<Entry<Arc<Frame>>>>; 2],
	) -> Result<Self, ParseError> {
		let mut said = api::Lists {
			counts: [0; 2],
			entries: [[api::Entry {
				order: 0,
				is_long: false,
			}; MAX_ACTIVE]; 2],
		};
		let mut slot_lists = [[0u8; MAX_ACTIVE]; 2];
		let mut frames: [Option<Arc<Frame>>; 17] = [const { None }; 17];
		for (list, entries) in lists.into_iter().enumerate() {
			if entries.len() > MAX_ACTIVE {
				return Err(ParseError::Invalid("num_ref_idx_active_minus1"));
			}
			said.counts[list] = entries.len() as u8;
			for (index, entry) in entries.into_iter().enumerate() {
				let entry = entry.ok_or(ParseError::Invalid("RefPicList"))?;
				let slot = usize::from(entry.slot);
				if slot >= frames.len() {
					return Err(ParseError::Invalid("RefPicList"));
				}
				said.entries[list][index] = api::Entry {
					order: entry.poc,
					is_long: entry.reference == Reference::LongTerm,
				};
				slot_lists[list][index] = entry.slot;
				frames[slot] = Some(entry.handle);
			}
		}
		let refs = api::SliceRefs::from_lists(&picture.0, header.clone(), said, slot_lists, poc)?;
		Ok(Self { refs, frames })
	}

	pub(super) fn slice(&self) -> &api::InterSlice {
		self.refs.inter_slice()
	}
}

/// Predicts the inter coding units of a picture.
pub(crate) struct Inter(pub(super) api::Inter);

impl Inter {
	/// Allocates scratch for this grid. Restart the core between pictures.
	pub fn new(picture: &Picture) -> Result<Self, ParseError> {
		api::inter(&picture.0).map(Self)
	}

	/// Writes the prediction samples of each inter coding unit of `unit` to `frame`, for a residual to be added. The units of the
	/// picture have to come in decoding order, those of intra slices included, each with its slice's `references`.
	pub fn predict(
		&mut self,
		references: &References,
		unit: &CodingTreeUnit,
		frame: &mut Frame,
	) -> Result<(), ParseError> {
		let mut slots = api::FrameSlots::empty();
		for (slot, handle) in references.frames.iter().enumerate() {
			if let Some(handle) = handle {
				slots = slots.with(slot, &handle.0);
			}
		}
		self.0.predict_ctu(&references.refs, &unit.0, &mut frame.0, &slots)
	}
}
