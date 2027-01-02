//! Thin Vulkan Standard Video shell over [`api::H265DecodeCore`].

use super::*;
use crate::codec::{h265_rps, std_video};
use vk::native::*;

pub(super) struct Stream {
	core: api::H265DecodeCore,
	frames: Readbacks,
}

impl Stream {
	pub(super) fn new() -> Self {
		Self {
			core: api::H265DecodeCore::new(),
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
		let restart = step.picture.as_ref().is_some_and(|pic| pic.restart);
		let mut out = self.frames.drain(&step.flushed, restart);
		if let Some(pic) = step.picture {
			let active = session.obtain(device, pic.format, pic.restart)?;
			if let Some(params) = &pic.params {
				parameters(active, params)?;
			}
			let mut info = std_video!(StdVideoDecodeH265PictureInfo {
				sps_video_parameter_set_id: pic.pic_info.sps_video_parameter_set_id,
				pps_seq_parameter_set_id: pic.pic_info.pps_seq_parameter_set_id,
				pps_pic_parameter_set_id: pic.pic_info.pps_pic_parameter_set_id,
				PicOrderCntVal: pic.pic_info.poc,
				NumDeltaPocsOfRefRpsIdx: pic.pic_info.num_delta_pocs_of_ref_rps_idx,
				NumBitsForSTRefPicSetInSlice: pic.pic_info.num_bits_for_st_ref_pic_set_in_slice,
				RefPicSetStCurrBefore: pic.pic_info.ref_pic_set_st_curr_before,
				RefPicSetStCurrAfter: pic.pic_info.ref_pic_set_st_curr_after,
				RefPicSetLtCurr: pic.pic_info.ref_pic_set_lt_curr,
			});
			info.flags.set_IrapPicFlag(pic.pic_info.is_irap.into());
			info.flags.set_IdrPicFlag(pic.pic_info.is_idr.into());
			info.flags.set_IsReference(pic.pic_info.is_reference.into());
			info.flags
				.set_short_term_ref_pic_set_sps_flag(pic.pic_info.short_term_ref_pic_set_sps_flag.into());
			let mut codec = vk::VideoDecodeH265PictureInfoKHR::default()
				.std_picture_info(&info)
				.slice_segment_offsets(&pic.slice_offsets);
			let std_refs: Vec<_> = pic
				.refs
				.iter()
				.map(|&(layer, r)| {
					let mut std = std_video!(StdVideoDecodeH265ReferenceInfo { PicOrderCntVal: r.poc });
					std.flags.set_used_for_long_term_reference(r.used_for_long_term.into());
					(layer, std)
				})
				.collect();
			let mut slots: Vec<_> = std_refs
				.iter()
				.map(|(layer, info)| {
					(
						*layer,
						vk::VideoDecodeH265DpbSlotInfoKHR::default().std_reference_info(info),
					)
				})
				.collect();
			let current = std_video!(StdVideoDecodeH265ReferenceInfo {
				PicOrderCntVal: pic.setup_poc
			});
			let mut setup = vk::VideoDecodeH265DpbSlotInfoKHR::default().std_reference_info(&current);
			let frame = active.picture(
				&pic.slice_bytes,
				timestamp,
				pic.layer,
				&mut setup,
				&mut slots,
				&mut codec,
			)?;
			let (stored_slot, bumped, len) = self.core.commit(pic.commit).map_err(decode_error)?;
			self.frames.store(stored_slot, frame);
			self.frames.output(&bumped[..len], &mut out);
		}
		if step.ended {
			out.extend(self.flush());
			*session = Session::default();
		}
		Ok(out)
	}
}

fn scaling(m: api::H265ScalingParams) -> StdVideoH265ScalingLists {
	StdVideoH265ScalingLists {
		ScalingList4x4: m.scaling_list_4x4,
		ScalingList8x8: m.scaling_list_8x8,
		ScalingList16x16: m.scaling_list_16x16,
		ScalingList32x32: m.scaling_list_32x32,
		ScalingListDCCoef16x16: m.dc_coef_16x16,
		ScalingListDCCoef32x32: m.dc_coef_32x32,
	}
}

fn parameters(session: &mut gpu::Resources, p: &api::H265DecodeParams) -> Result<(), Error> {
	let mut profile = std_video!(StdVideoH265ProfileTierLevel {
		general_profile_idc: crate::codec::H265_PROFILE,
		general_level_idc: p.ptl.general_level_idc,
	});
	profile.flags.set_general_tier_flag(p.ptl.general_tier_flag.into());
	profile
		.flags
		.set_general_progressive_source_flag(p.ptl.general_progressive_source_flag.into());
	profile
		.flags
		.set_general_interlaced_source_flag(p.ptl.general_interlaced_source_flag.into());
	profile
		.flags
		.set_general_non_packed_constraint_flag(p.ptl.general_non_packed_constraint_flag.into());
	profile
		.flags
		.set_general_frame_only_constraint_flag(p.ptl.general_frame_only_constraint_flag.into());
	let vb = StdVideoH265DecPicBufMgr {
		max_latency_increase_plus1: p.vps_buf_mgr.max_latency_increase_plus1,
		max_dec_pic_buffering_minus1: p.vps_buf_mgr.max_dec_pic_buffering_minus1,
		max_num_reorder_pics: p.vps_buf_mgr.max_num_reorder_pics,
	};
	let mut video = std_video!(StdVideoH265VideoParameterSet {
		vps_video_parameter_set_id: p.vps_video_parameter_set_id,
		vps_max_sub_layers_minus1: p.vps_max_sub_layers_minus1,
		pDecPicBufMgr: &vb,
		pProfileTierLevel: &profile,
	});
	video
		.flags
		.set_vps_temporal_id_nesting_flag(p.vps_temporal_id_nesting_flag.into());
	video
		.flags
		.set_vps_sub_layer_ordering_info_present_flag(p.vps_sub_layer_ordering_info_present_flag.into());
	let sb = StdVideoH265DecPicBufMgr {
		max_latency_increase_plus1: p.sps_buf_mgr.max_latency_increase_plus1,
		max_dec_pic_buffering_minus1: p.sps_buf_mgr.max_dec_pic_buffering_minus1,
		max_num_reorder_pics: p.sps_buf_mgr.max_num_reorder_pics,
	};
	let sets: Vec<_> = p.short_term_sets.iter().copied().map(h265_rps).collect();
	let mut seq = std_video!(StdVideoH265SequenceParameterSet {
		chroma_format_idc: 1,
		pic_width_in_luma_samples: p.pic_width_in_luma_samples,
		pic_height_in_luma_samples: p.pic_height_in_luma_samples,
		sps_video_parameter_set_id: p.sps_video_parameter_set_id,
		sps_max_sub_layers_minus1: p.sps_max_sub_layers_minus1,
		sps_seq_parameter_set_id: p.sps_seq_parameter_set_id,
		log2_max_pic_order_cnt_lsb_minus4: p.log2_max_pic_order_cnt_lsb_minus4,
		log2_min_luma_coding_block_size_minus3: p.log2_min_luma_coding_block_size_minus3,
		log2_diff_max_min_luma_coding_block_size: p.log2_diff_max_min_luma_coding_block_size,
		log2_min_luma_transform_block_size_minus2: p.log2_min_luma_transform_block_size_minus2,
		log2_diff_max_min_luma_transform_block_size: p.log2_diff_max_min_luma_transform_block_size,
		max_transform_hierarchy_depth_inter: p.max_transform_hierarchy_depth_inter,
		max_transform_hierarchy_depth_intra: p.max_transform_hierarchy_depth_intra,
		pProfileTierLevel: &profile,
		pDecPicBufMgr: &sb,
		num_short_term_ref_pic_sets: sets.len() as u8,
		conf_win_left_offset: p.conf_win_left_offset,
		conf_win_top_offset: p.conf_win_top_offset,
		conf_win_right_offset: p.conf_win_right_offset,
		conf_win_bottom_offset: p.conf_win_bottom_offset,
		pcm_sample_bit_depth_luma_minus1: p.pcm_sample_bit_depth_luma_minus1,
		pcm_sample_bit_depth_chroma_minus1: p.pcm_sample_bit_depth_chroma_minus1,
		log2_min_pcm_luma_coding_block_size_minus3: p.log2_min_pcm_luma_coding_block_size_minus3,
		log2_diff_max_min_pcm_luma_coding_block_size: p.log2_diff_max_min_pcm_luma_coding_block_size,
	});
	if !sets.is_empty() {
		seq.pShortTermRefPicSet = sets.as_ptr();
	}
	let long = p.long_term.map(|r| StdVideoH265LongTermRefPicsSps {
		lt_ref_pic_poc_lsb_sps: r.poc_lsb,
		used_by_curr_pic_lt_sps_flag: r.used_by_curr_pic_lt_sps_flag,
	});
	if let (Some(r), Some(std_long)) = (p.long_term, &long) {
		seq.flags.set_long_term_ref_pics_present_flag(1);
		seq.num_long_term_ref_pics_sps = r.count;
		seq.pLongTermRefPicsSps = std_long;
	}
	let f = &mut seq.flags;
	f.set_conformance_window_flag(p.conformance_window_flag.into());
	f.set_pcm_enabled_flag(p.pcm_enabled_flag.into());
	f.set_pcm_loop_filter_disabled_flag(p.pcm_loop_filter_disabled_flag.into());
	f.set_sps_temporal_id_nesting_flag(p.sps_temporal_id_nesting_flag.into());
	f.set_sps_sub_layer_ordering_info_present_flag(p.sps_sub_layer_ordering_info_present_flag.into());
	f.set_amp_enabled_flag(p.amp_enabled_flag.into());
	f.set_sample_adaptive_offset_enabled_flag(p.sample_adaptive_offset_enabled_flag.into());
	f.set_sps_temporal_mvp_enabled_flag(p.sps_temporal_mvp_enabled_flag.into());
	f.set_strong_intra_smoothing_enabled_flag(p.strong_intra_smoothing_enabled_flag.into());
	f.set_scaling_list_enabled_flag(p.scaling_list_enabled_flag.into());

	let mut pic = std_video!(StdVideoH265PictureParameterSet {
		pps_pic_parameter_set_id: p.pps_pic_parameter_set_id,
		pps_seq_parameter_set_id: p.pps_seq_parameter_set_id,
		sps_video_parameter_set_id: p.pps_vps_id,
		num_extra_slice_header_bits: p.num_extra_slice_header_bits,
		num_ref_idx_l0_default_active_minus1: p.num_ref_idx_l0_default_active_minus1,
		num_ref_idx_l1_default_active_minus1: p.num_ref_idx_l1_default_active_minus1,
		init_qp_minus26: p.init_qp_minus26,
		diff_cu_qp_delta_depth: p.diff_cu_qp_delta_depth,
		pps_cb_qp_offset: p.pps_cb_qp_offset,
		pps_cr_qp_offset: p.pps_cr_qp_offset,
		log2_parallel_merge_level_minus2: p.log2_parallel_merge_level_minus2,
		pps_beta_offset_div2: p.pps_beta_offset_div2,
		pps_tc_offset_div2: p.pps_tc_offset_div2,
		num_tile_columns_minus1: p.num_tile_columns_minus1,
		num_tile_rows_minus1: p.num_tile_rows_minus1,
		column_width_minus1: p.column_width_minus1,
		row_height_minus1: p.row_height_minus1,
	});
	let f = &mut pic.flags;
	f.set_dependent_slice_segments_enabled_flag(p.dependent_slice_segments_enabled_flag.into());
	f.set_output_flag_present_flag(p.output_flag_present_flag.into());
	f.set_sign_data_hiding_enabled_flag(p.sign_data_hiding_enabled_flag.into());
	f.set_cabac_init_present_flag(p.cabac_init_present_flag.into());
	f.set_constrained_intra_pred_flag(p.constrained_intra_pred_flag.into());
	f.set_transform_skip_enabled_flag(p.transform_skip_enabled_flag.into());
	f.set_cu_qp_delta_enabled_flag(p.cu_qp_delta_enabled_flag.into());
	f.set_pps_slice_chroma_qp_offsets_present_flag(p.pps_slice_chroma_qp_offsets_present_flag.into());
	f.set_weighted_pred_flag(p.weighted_pred_flag.into());
	f.set_weighted_bipred_flag(p.weighted_bipred_flag.into());
	f.set_transquant_bypass_enabled_flag(p.transquant_bypass_enabled_flag.into());
	f.set_entropy_coding_sync_enabled_flag(p.entropy_coding_sync_enabled_flag.into());
	f.set_pps_loop_filter_across_slices_enabled_flag(p.pps_loop_filter_across_slices_enabled_flag.into());
	f.set_lists_modification_present_flag(p.lists_modification_present_flag.into());
	f.set_slice_segment_header_extension_present_flag(p.slice_segment_header_extension_present_flag.into());
	f.set_deblocking_filter_control_present_flag(p.deblocking_filter_control_present_flag.into());
	f.set_deblocking_filter_override_enabled_flag(p.deblocking_filter_override_enabled_flag.into());
	f.set_pps_deblocking_filter_disabled_flag(p.pps_deblocking_filter_disabled_flag.into());
	f.set_tiles_enabled_flag(p.tiles_enabled_flag.into());
	f.set_uniform_spacing_flag(p.uniform_spacing_flag.into());
	f.set_loop_filter_across_tiles_enabled_flag(p.loop_filter_across_tiles_enabled_flag.into());
	let sequence_lists = p.sps_scaling.map(scaling);
	if let Some(lists) = &sequence_lists {
		seq.flags.set_sps_scaling_list_data_present_flag(1);
		seq.pScalingLists = lists;
	}
	let picture_lists = p.pps_scaling.map(scaling);
	if let Some(lists) = &picture_lists {
		pic.flags.set_pps_scaling_list_data_present_flag(1);
		pic.pScalingLists = lists;
	}
	let add = vk::VideoDecodeH265SessionParametersAddInfoKHR::default()
		.std_vp_ss(std::slice::from_ref(&video))
		.std_sp_ss(std::slice::from_ref(&seq))
		.std_pp_ss(std::slice::from_ref(&pic));
	session.parameters(
		&mut vk::VideoDecodeH265SessionParametersCreateInfoKHR::default()
			.max_std_vps_count(1)
			.max_std_sps_count(1)
			.max_std_pps_count(1)
			.parameters_add_info(&add),
	)
}
