//! Public picture identity and POC state over the generated H.264 core.
#![forbid(unsafe_code)]

use super::{Error, NaluHeader, PicOrderCnt, SliceHeader, Sps};
use crate::api::{self, PocHeader};
pub use crate::api::{PocOutput, au_boundary};

impl From<&SliceHeader> for PocHeader {
	fn from(h: &SliceHeader) -> Self {
		Self {
			frame_num: h.frame_num,
			pps_id: h.pps_id,
			field_pic: h.field_pic,
			bottom_field: h.bottom_field,
			pic_order_cnt_lsb: h.pic_order_cnt_lsb,
			delta_pic_order_cnt_bottom: h.delta_pic_order_cnt_bottom,
			delta_pic_order_cnt: h.delta_pic_order_cnt,
			idr_pic_id: h.idr_pic_id,
		}
	}
}

/// The fields clause 7.4.1.2.4 compares between primary H.264 pictures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PictureId(api::PictureId);

impl PictureId {
	/// Builds the identity of a primary picture from its first slice.
	pub fn new(nal: NaluHeader, header: &SliceHeader, sps: &Sps) -> Self {
		Self(api::PictureId::identify(nal, header.into(), sps))
	}

	/// Returns whether two slices belong to the same primary picture.
	pub fn same_picture(&self, other: &Self) -> bool {
		self.0.same_picture(&other.0)
	}
}

/// A state transition returned by [`PocTracker::derive`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PocUpdate(api::PocUpdate);

/// H.264 8.2.1 picture order state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PocTracker(api::PocTracker);

impl Default for PocTracker {
	fn default() -> Self {
		Self::seeded_h264(0, 0, 0, 0, 0, false)
	}
}

impl PocTracker {
	/// Creates a tracker from the previous-picture state of an H.264 stream.
	pub fn seeded_h264(
		frame_num: u32,
		frame_offset: i64,
		prev_msb: i64,
		prev_lsb: i64,
		prev_top: i64,
		prev_mmco5: bool,
	) -> Self {
		Self(api::PocTracker::seeded_h264(
			frame_num,
			frame_offset,
			prev_msb,
			prev_lsb,
			prev_top,
			prev_mmco5,
		))
	}

	/// Derives a picture without changing this tracker.
	pub fn derive(&self, nal: NaluHeader, header: &SliceHeader, sps: &Sps) -> Result<(PocOutput, PocUpdate), Error> {
		let (output, update) = self.0.picture(nal, header.into(), sps, header.marking.clone())?;
		Ok((output, PocUpdate(update)))
	}

	/// The frame-number offset used by the gap process (8.2.5.2).
	pub fn frame_num_offset(&self, max_frame_num: u32, frame_num: u32) -> Result<i64, Error> {
		self.0.frame_num_offset(max_frame_num, frame_num)
	}

	/// Derives the count of an inferred reference picture in a frame-number gap.
	pub fn inferred(pic_order_cnt: &PicOrderCnt, frame_offset: i64, frame_num: u32) -> Result<i32, Error> {
		api::PocTracker::inferred(pic_order_cnt, frame_offset, frame_num)
	}

	/// Derives both field counts of an inferred reference picture in a frame-number gap.
	pub fn inferred_fields(
		pic_order_cnt: &PicOrderCnt,
		frame_offset: i64,
		frame_num: u32,
	) -> Result<(i32, i32), Error> {
		api::PocTracker::inferred_fields(pic_order_cnt, frame_offset, frame_num)
	}

	/// Advances the previous-picture state over inferred gap pictures.
	pub fn advance_gap(&mut self, frame_num: u32, frame_offset: i64) {
		self.0.advance_gap(frame_num, frame_offset);
	}

	/// Seeds the state used when joining at a recovery point.
	pub fn seed_join(&mut self, frame_num: u32, frame_offset: i64, pic_order_cnt_lsb: u32) {
		self.0.seed_join(frame_num, frame_offset, pic_order_cnt_lsb);
	}

	/// Commits a state transition previously returned by [`Self::derive`].
	pub fn commit(&mut self, update: PocUpdate) {
		self.0.commit(update.0);
	}

	/// Discards all picture order state.
	pub fn reset(&mut self) {
		self.0.reset();
	}
}

#[cfg(test)]
mod test;
