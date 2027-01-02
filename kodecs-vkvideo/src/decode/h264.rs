//! Thin Vulkan Standard Video shell over [`api::H264DecodeCore`].

use super::*;
use crate::codec::std_video;
use vk::native::*;

pub(super) struct Stream {
	core: api::H264DecodeCore,
	frames: Readbacks,
}

impl Stream {
	pub(super) fn new() -> Self {
		Self {
			core: api::H264DecodeCore::new(),
			frames: Readbacks::default(),
		}
	}

	pub(super) fn flush(&mut self) -> Vec<DecodedFrame> {
		let (slots, len) = self.core.flush();
		self.frames.drain(&slots[..len], true)
	}

	pub(super) fn decode(
		&mut self,
		device: &Arc<Inner>,
		session: &mut Session,
		data: &[u8],
		timestamp: u64,
	) -> Result<Vec<DecodedFrame>, Error> {
		let step = self.core.prepare(data).map_err(decode_error)?;
		let restart = step.picture.as_ref().is_some_and(|pic| pic.idr);
		let mut out = self.frames.drain(&step.flushed, restart);
		if let Some(pic) = step.picture {
			let active = session.obtain(device, pic.format, pic.idr)?;
			if let Some(params) = &pic.params {
				parameters(active, params)?;
			}
			let refs: Vec<_> = pic.refs.iter().map(|&(layer, r)| (layer, reference(r))).collect();
			let mut slots: Vec<_> = refs
				.iter()
				.map(|(layer, info)| {
					(
						*layer,
						vk::VideoDecodeH264DpbSlotInfoKHR::default().std_reference_info(info),
					)
				})
				.collect();
			let mut std_pic = std_video!(StdVideoDecodeH264PictureInfo {
				seq_parameter_set_id: pic.pic_info.seq_parameter_set_id,
				pic_parameter_set_id: pic.pic_info.pic_parameter_set_id,
				frame_num: pic.pic_info.frame_num,
				idr_pic_id: pic.pic_info.idr_pic_id,
				PicOrderCnt: pic.pic_info.pic_order_cnt,
			});
			std_pic.flags.set_is_intra(pic.pic_info.is_intra.into());
			std_pic.flags.set_IdrPicFlag(pic.pic_info.is_idr.into());
			std_pic.flags.set_is_reference(pic.pic_info.is_reference.into());
			let mut info = vk::VideoDecodeH264PictureInfoKHR::default()
				.std_picture_info(&std_pic)
				.slice_offsets(&pic.slice_offsets);
			let current = reference(pic.setup_ref);
			let mut setup = vk::VideoDecodeH264DpbSlotInfoKHR::default().std_reference_info(&current);
			let frame = active.picture(
				&pic.slice_bytes,
				timestamp,
				pic.layer,
				&mut setup,
				&mut slots,
				&mut info,
			)?;
			let (stored_slot, bumped, len) = self.core.commit(pic.commit).map_err(decode_error)?;
			self.frames.store(Some(stored_slot), frame);
			self.frames.output(&bumped[..len], &mut out);
		}
		if step.ended {
			out.extend(self.flush());
			*session = Session::default();
		}
		Ok(out)
	}
}

fn reference(r: api::H264DecodeRef) -> StdVideoDecodeH264ReferenceInfo {
	let mut info = std_video!(StdVideoDecodeH264ReferenceInfo {
		FrameNum: r.frame_num,
		PicOrderCnt: r.pic_order_cnt,
	});
	info.flags.set_used_for_long_term_reference(r.used_for_long_term.into());
	info
}

fn scaling(s: api::H264ScalingParams) -> StdVideoH264ScalingLists {
	let mut lists = std_video!(StdVideoH264ScalingLists {
		scaling_list_present_mask: u16::from(s.scaling_list_present_mask),
		ScalingList4x4: s.lists_4x4,
	});
	lists.ScalingList8x8[..2].copy_from_slice(&s.lists_8x8);
	lists
}

fn parameters(session: &mut gpu::Resources, p: &api::H264DecodeParams) -> Result<(), Error> {
	let mut seq = std_video!(StdVideoH264SequenceParameterSet {
		profile_idc: p.profile_idc,
		level_idc: p.level_idc,
		chroma_format_idc: 1,
		seq_parameter_set_id: p.seq_parameter_set_id,
		log2_max_frame_num_minus4: p.log2_max_frame_num_minus4,
		pic_order_cnt_type: p.pic_order_cnt_type,
		log2_max_pic_order_cnt_lsb_minus4: p.log2_max_pic_order_cnt_lsb_minus4,
		offset_for_non_ref_pic: p.offset_for_non_ref_pic,
		offset_for_top_to_bottom_field: p.offset_for_top_to_bottom_field,
		num_ref_frames_in_pic_order_cnt_cycle: p.offset_for_ref_frame.len() as u8,
		max_num_ref_frames: p.max_num_ref_frames,
		pic_width_in_mbs_minus1: p.pic_width_in_mbs_minus1,
		pic_height_in_map_units_minus1: p.pic_height_in_map_units_minus1,
		frame_crop_left_offset: p.frame_crop_left_offset,
		frame_crop_top_offset: p.frame_crop_top_offset,
		frame_crop_right_offset: p.frame_crop_right_offset,
		frame_crop_bottom_offset: p.frame_crop_bottom_offset,
	});
	if !p.offset_for_ref_frame.is_empty() {
		seq.pOffsetForRefFrame = p.offset_for_ref_frame.as_ptr();
	}
	let f = &mut seq.flags;
	f.set_delta_pic_order_always_zero_flag(p.delta_pic_order_always_zero_flag.into());
	f.set_frame_cropping_flag(p.frame_cropping_flag.into());
	f.set_frame_mbs_only_flag(1);
	f.set_constraint_set0_flag((p.constraint_flags >> 7).into());
	f.set_constraint_set1_flag(((p.constraint_flags >> 6) & 1).into());
	f.set_constraint_set2_flag(((p.constraint_flags >> 5) & 1).into());
	f.set_constraint_set3_flag(((p.constraint_flags >> 4) & 1).into());
	f.set_constraint_set4_flag(((p.constraint_flags >> 3) & 1).into());
	f.set_constraint_set5_flag(((p.constraint_flags >> 2) & 1).into());
	f.set_gaps_in_frame_num_value_allowed_flag(p.gaps_in_frame_num_allowed.into());
	f.set_direct_8x8_inference_flag(p.direct_8x8_inference.into());
	let mut pic = std_video!(StdVideoH264PictureParameterSet {
		seq_parameter_set_id: p.pps_seq_parameter_set_id,
		pic_parameter_set_id: p.pps_pic_parameter_set_id,
		num_ref_idx_l0_default_active_minus1: p.num_ref_idx_l0_default_active_minus1,
		num_ref_idx_l1_default_active_minus1: p.num_ref_idx_l1_default_active_minus1,
		weighted_bipred_idc: p.weighted_bipred_idc,
		pic_init_qp_minus26: p.pic_init_qp_minus26,
		pic_init_qs_minus26: p.pic_init_qs_minus26,
		chroma_qp_index_offset: p.chroma_qp_index_offset,
		second_chroma_qp_index_offset: p.second_chroma_qp_index_offset,
	});
	let f = &mut pic.flags;
	f.set_entropy_coding_mode_flag(p.entropy_coding_mode.into());
	f.set_deblocking_filter_control_present_flag(p.deblocking_filter_control_present.into());
	f.set_weighted_pred_flag(p.weighted_pred.into());
	f.set_transform_8x8_mode_flag(p.transform_8x8_mode.into());
	f.set_constrained_intra_pred_flag(p.constrained_intra_pred.into());
	f.set_bottom_field_pic_order_in_frame_present_flag(p.bottom_field_pic_order_in_frame_present.into());
	f.set_redundant_pic_cnt_present_flag(p.redundant_pic_cnt_present.into());
	let sequence_lists = p.sps_scaling.map(scaling);
	if let Some(lists) = &sequence_lists {
		seq.flags.set_seq_scaling_matrix_present_flag(1);
		seq.pScalingLists = lists;
	}
	let picture_lists = p.pps_scaling.map(scaling);
	if let Some(lists) = &picture_lists {
		pic.flags.set_pic_scaling_matrix_present_flag(1);
		pic.pScalingLists = lists;
	}
	let add = vk::VideoDecodeH264SessionParametersAddInfoKHR::default()
		.std_sp_ss(std::slice::from_ref(&seq))
		.std_pp_ss(std::slice::from_ref(&pic));
	session.parameters(
		&mut vk::VideoDecodeH264SessionParametersCreateInfoKHR::default()
			.max_std_sps_count(1)
			.max_std_pps_count(1)
			.parameters_add_info(&add),
	)
}
