//! Public builders for the generated Annex B syntax writer.
#![forbid(unsafe_code)]

use super::{
	Crop, Error, Level, Limits, Marking, Modification, NaluHeader, PicOrderCnt, Pps, Profile, SliceHeader, SliceType,
	Sps, Vui,
};
use crate::api;

#[cfg(any(test, feature = "encode"))]
pub(crate) use api::BitWriter;
#[cfg(feature = "encode")]
pub(crate) use api::nal;

impl Default for api::BitWriter {
	fn default() -> Self {
		Self::new()
	}
}

impl Clone for api::BitWriter {
	fn clone(&self) -> Self {
		let mut copy = Self::new();
		copy.append(self);
		copy
	}
}

impl std::fmt::Debug for api::BitWriter {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("BitWriter")
			.field("bits", &self.len())
			.finish_non_exhaustive()
	}
}

#[cfg(feature = "encode")]
pub(crate) fn slice_bits(header: &SliceHeader, nal: NaluHeader, sps: &Sps, pps: &Pps) -> Result<BitWriter, Error> {
	api::slice_bits(header.clone(), nal, sps, pps)
}

impl SliceHeader {
	/// Appends this header as the start of an Annex B NAL unit, zero padded to a whole byte,
	/// and returns the number of padding bits. Slice data starts at the first of those bits, or
	/// at the next byte when there are none. A header ending in zero bytes gets no trailing
	/// emulation prevention byte, since the slice data after it decides whether one is needed.
	/// In data partition A, `slice_id` comes first, at that same point.
	pub fn write(&self, nal: NaluHeader, sps: &Sps, pps: &Pps, out: &mut Vec<u8>) -> Result<u8, Error> {
		api::write_slice(self.clone(), nal, sps, pps, out)
	}
}

/// Builds an SPS for progressive 8-bit 4:2:0 frames.
#[derive(Debug, Clone)]
pub struct SpsBuilder {
	sps: Sps,
	width: u32,
	height: u32,
}

impl SpsBuilder {
	/// An SPS with id 0, 4-bit `frame_num` and POC LSBs, one reference frame, direct 8x8
	/// inference, and no VUI.
	pub fn new(profile: Profile, level: Level) -> Self {
		Self {
			sps: Sps {
				profile,
				constraint_flags: 0,
				level,
				limits: Limits {
					max_fs: 0,
					max_dpb_mbs: 0,
					max_nal_bytes: 0,
				},
				id: 0,
				chroma_format_idc: 1,
				separate_colour_plane: false,
				bit_depth_luma: 8,
				bit_depth_chroma: 8,
				transform_bypass: false,
				scaling: None,
				log2_max_frame_num: 4,
				pic_order_cnt: PicOrderCnt::Lsb { log2_max_lsb: 4 },
				max_num_ref_frames: 1,
				gaps_in_frame_num_allowed: false,
				width_mbs: 0,
				height_mbs: 0,
				frame_mbs_only: true,
				mb_adaptive_frame_field: false,
				direct_8x8_inference: true,
				crop: None,
				vui: None,
				max_dpb_frames: 0,
			},
			width: 0,
			height: 0,
		}
	}

	/// `constraint_set0_flag` to `constraint_set5_flag` in bits 7 to 2.
	pub fn constraint_flags(mut self, flags: u8) -> Self {
		self.sps.constraint_flags = flags;
		self
	}

	/// `seq_parameter_set_id`, up to 31.
	pub fn id(mut self, id: u8) -> Self {
		self.sps.id = id;
		self
	}

	/// The picture size in luma samples, which must be set. An odd size is refused, since
	/// 4:2:0 crops in pairs of samples.
	pub fn resolution(mut self, width: u32, height: u32) -> Self {
		self.width = width;
		self.height = height;
		self
	}

	/// Further crop the requested resolution on any side, in even luma samples.
	/// The builder also hides any padding to whole macroblocks on the right and bottom.
	pub fn crop(mut self, crop: Crop) -> Self {
		self.sps.crop = Some(crop);
		self
	}

	/// `log2_max_frame_num_minus4 + 4`, in 4..=16.
	pub fn log2_max_frame_num(mut self, log2: u8) -> Self {
		self.sps.log2_max_frame_num = log2;
		self
	}

	/// `pic_order_cnt_type` and what it brings.
	pub fn pic_order_cnt(mut self, poc: PicOrderCnt) -> Self {
		self.sps.pic_order_cnt = poc;
		self
	}

	/// `max_num_ref_frames`.
	pub fn max_num_ref_frames(mut self, frames: u8) -> Self {
		self.sps.max_num_ref_frames = frames;
		self
	}

	/// `gaps_in_frame_num_value_allowed_flag`, false by default.
	pub fn gaps_in_frame_num_allowed(mut self, enabled: bool) -> Self {
		self.sps.gaps_in_frame_num_allowed = enabled;
		self
	}

	/// `direct_8x8_inference_flag`.
	pub fn direct_8x8_inference(mut self, direct: bool) -> Self {
		self.sps.direct_8x8_inference = direct;
		self
	}

	/// `vui_parameters`.
	pub fn vui(mut self, vui: Vui) -> Self {
		self.sps.vui = Some(vui);
		self
	}

	/// The SPS, as the parser reads it back, or the error it reports.
	pub fn build(self) -> Result<Sps, Error> {
		api::build_sps(self.sps, self.width, self.height)
	}
}

/// Builds a PPS against its SPS, with one slice group.
#[derive(Debug, Clone)]
pub struct PpsBuilder<'a> {
	sps: &'a Sps,
	pps: Pps,
}

impl<'a> PpsBuilder<'a> {
	/// A CAVLC PPS with id 0, one default reference per list, and `pic_init_qp` 26.
	pub fn new(sps: &'a Sps) -> Self {
		Self {
			sps,
			pps: Pps {
				id: 0,
				sps_id: sps.id,
				entropy_coding_mode: false,
				bottom_field_pic_order_in_frame_present: false,
				num_ref_idx_l0_default_active: 1,
				num_ref_idx_l1_default_active: 1,
				weighted_pred: false,
				weighted_bipred_idc: 0,
				pic_init_qp: 26,
				pic_init_qs: 26,
				chroma_qp_index_offset: 0,
				deblocking_filter_control_present: false,
				constrained_intra_pred: false,
				redundant_pic_cnt_present: false,
				transform_8x8_mode: false,
				scaling: None,
				second_chroma_qp_index_offset: 0,
			},
		}
	}

	/// `pic_parameter_set_id`.
	pub fn id(mut self, id: u8) -> Self {
		self.pps.id = id;
		self
	}

	/// `entropy_coding_mode_flag`: CABAC rather than CAVLC.
	pub fn entropy_coding_mode(mut self, cabac: bool) -> Self {
		self.pps.entropy_coding_mode = cabac;
		self
	}

	/// `num_ref_idx_l0_default_active_minus1 + 1`, in 1..=32.
	pub fn num_ref_idx_l0_default_active(mut self, count: u8) -> Self {
		self.pps.num_ref_idx_l0_default_active = count;
		self
	}

	/// `pic_init_qp_minus26 + 26`, in `-QpBdOffsetY..=51`.
	pub fn pic_init_qp(mut self, qp: i32) -> Self {
		self.pps.pic_init_qp = qp;
		self
	}

	/// `deblocking_filter_control_present_flag`.
	pub fn deblocking_filter_control_present(mut self, present: bool) -> Self {
		self.pps.deblocking_filter_control_present = present;
		self
	}

	/// `transform_8x8_mode_flag`.
	pub fn transform_8x8_mode(mut self, enabled: bool) -> Self {
		self.pps.transform_8x8_mode = enabled;
		self
	}

	/// The PPS, as the parser reads it back against its SPS, or the error it reports.
	pub fn build(self) -> Result<Pps, Error> {
		api::build_pps(self.sps, &self.pps)
	}
}

/// Builds a slice header against its SPS and PPS.
#[derive(Debug, Clone)]
pub struct SliceHeaderBuilder<'a> {
	sps: &'a Sps,
	pps: &'a Pps,
	header: SliceHeader,
}

impl<'a> SliceHeaderBuilder<'a> {
	/// A header for the slice starting the picture, with the PPS's default reference counts,
	/// its `pic_init_qp`, and sliding window or IDR reference marking.
	pub fn new(sps: &'a Sps, pps: &'a Pps, slice_type: SliceType) -> Self {
		let (l0, l1) = match slice_type {
			SliceType::I | SliceType::Si => (0, 0),
			SliceType::P | SliceType::Sp => (pps.num_ref_idx_l0_default_active, 0),
			SliceType::B => (pps.num_ref_idx_l0_default_active, pps.num_ref_idx_l1_default_active),
		};
		Self {
			sps,
			pps,
			header: SliceHeader {
				header_bit_size: 0,
				first_mb_in_slice: 0,
				slice_type_raw: slice_type as u8,
				slice_type,
				pps_id: pps.id,
				colour_plane_id: 0,
				frame_num: 0,
				field_pic: false,
				bottom_field: false,
				idr_pic_id: None,
				pic_order_cnt_lsb: 0,
				delta_pic_order_cnt_bottom: 0,
				delta_pic_order_cnt: [0, 0],
				redundant_pic_cnt: 0,
				direct_spatial_mv_pred: false,
				num_ref_idx_l0_active: l0,
				num_ref_idx_l1_active: l1,
				modification_l0: None,
				modification_l1: None,
				weights: None,
				marking: None,
				cabac_init_idc: 0,
				slice_qp: pps.pic_init_qp,
				sp_for_switch: false,
				slice_qs: 0,
				disable_deblocking_filter_idc: 0,
				slice_alpha_c0_offset_div2: 0,
				slice_beta_offset_div2: 0,
			},
		}
	}

	/// `first_mb_in_slice`.
	pub fn first_mb_in_slice(mut self, mb: u32) -> Self {
		self.header.first_mb_in_slice = mb;
		self
	}

	/// `frame_num`, below `MaxFrameNum`.
	pub fn frame_num(mut self, frame_num: u32) -> Self {
		self.header.frame_num = frame_num;
		self
	}

	/// `pic_order_cnt_lsb`, below `MaxPicOrderCntLsb`.
	pub fn pic_order_cnt_lsb(mut self, lsb: u32) -> Self {
		self.header.pic_order_cnt_lsb = lsb;
		self
	}

	/// `SliceQPY`, the PPS's `pic_init_qp` by default.
	pub fn slice_qp(mut self, qp: i32) -> Self {
		self.header.slice_qp = qp;
		self
	}

	/// `idr_pic_id`, which IDR pictures require and others refuse.
	pub fn idr_pic_id(mut self, id: u32) -> Self {
		self.header.idr_pic_id = Some(id);
		self
	}

	/// `num_ref_idx_l0_active_minus1 + 1` for a P slice.
	pub fn num_ref_idx_l0_active(mut self, count: u8) -> Self {
		self.header.num_ref_idx_l0_active = count;
		self
	}

	/// Explicit list 0 modification operations.
	pub fn modification_l0(mut self, operations: Option<Vec<Modification>>) -> Self {
		self.header.modification_l0 = operations;
		self
	}

	/// Reference marking for this picture.
	pub fn marking(mut self, marking: Marking) -> Self {
		self.header.marking = Some(marking);
		self
	}

	/// The header of a slice in the NAL unit `nal`, as the parser reads it back, or the error
	/// it reports.
	pub fn build(self, nal: NaluHeader) -> Result<SliceHeader, Error> {
		api::build_slice(self.header, nal, self.sps, self.pps)
	}
}

#[cfg(test)]
mod test;
