//! Thin FFI marshaling between the proven Rattle codec core and Vulkan Standard Video structures.

use crate::{Codec, Config, Error, api, unsupported};
use ash::vk::{self, native::*};

/// The most pictures from one IDR picture to the next. Neither `frame_num` nor the picture order
/// count then wraps within the 12 bits the shortest of them has.
pub const MAX_GOP: u32 = 4095;

pub(crate) const H264_PROFILE: StdVideoH264ProfileIdc = StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_MAIN;
pub(crate) const H265_PROFILE: StdVideoH265ProfileIdc = StdVideoH265ProfileIdc_STD_VIDEO_H265_PROFILE_IDC_MAIN;

/// Builds a Standard Video structure whose other fields are zero.
macro_rules! std_video {
	($ty:ident { $($field:ident: $value:expr),* $(,)? }) => {
		$ty {
			$($field: $value,)*
			// SAFETY: the native Standard Video structures hold only integers, bitfields, arrays, and
			// nullable raw pointers, for all of which zero is a value.
			..unsafe { std::mem::zeroed::<$ty>() }
		}
	};
}

pub(crate) use std_video;

fn codec_error(error: api::CodecError) -> Error {
	match error {
		api::CodecError::UnsupportedTiming => unsupported("the frame rate's numerator does not fit H.264 timing"),
		api::CodecError::UnsupportedDepths => unsupported("the driver changed the verified H.265 transform depths"),
		api::CodecError::MissingSets => Error::Headers("driver omitted a required parameter set".into()),
		api::CodecError::ChangedSize => Error::Headers("driver changed the visible picture size".into()),
		api::CodecError::Headers => Error::Headers("invalid or modified codec headers".into()),
		api::CodecError::MissingReference => Error::Headers("a picture's reference is missing".into()),
		api::CodecError::OutOfMemory => Error::OutOfMemory,
	}
}

/// A codec level, from H.264 Annex A or H.265 Annex A's Main tier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Level {
	/// The `level_idc` the stream carries: 10 times an H.264 level, and 30 times an H.265 one.
	pub idc: u8,
	/// The level's highest bitrate, in bits per second.
	pub max_bitrate: u64,
}

impl Level {
	/// The lowest level covering the stream, up to the device's `max`, so that a small stream never
	/// claims one its decoders may refuse. `max` and the second result are Standard Video's
	/// numbers, which count levels from zero.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn lowest(config: &Config, coded: vk::Extent2D, max: u32) -> Result<(Self, u32), Error> {
		let level = api::lowest_level(
			config.codec.to_core(),
			coded.width,
			coded.height,
			config.framerate.numerator.get(),
			config.framerate.denominator.get(),
			config.rate_control.bitrate.get(),
			max,
		)
		.ok_or_else(|| unsupported("the stream needs a higher codec level than the device encodes"))?;
		Ok((
			Self {
				idc: level.idc,
				max_bitrate: level.max_bitrate,
			},
			level.index,
		))
	}
}

/// Calls `with` with the Vulkan Video profile of `codec`, which every object of a session names.
/// It heads a chain of its own that `push_next` must not extend, as that writes to the chain's tail
/// through this shared borrow. Link other structures ahead of it.
pub(crate) fn profile<T>(codec: Codec, with: impl FnOnce(&vk::VideoProfileInfoKHR<'_>) -> T) -> T {
	let mut usage = vk::VideoEncodeUsageInfoKHR::default()
		.video_usage_hints(vk::VideoEncodeUsageFlagsKHR::STREAMING)
		.tuning_mode(vk::VideoEncodeTuningModeKHR::LOW_LATENCY);
	let base = vk::VideoProfileInfoKHR::default()
		.video_codec_operation(crate::device::operation(codec))
		.chroma_subsampling(vk::VideoChromaSubsamplingFlagsKHR::TYPE_420)
		.luma_bit_depth(vk::VideoComponentBitDepthFlagsKHR::TYPE_8)
		.chroma_bit_depth(vk::VideoComponentBitDepthFlagsKHR::TYPE_8)
		.push_next(&mut usage);
	match codec {
		Codec::H264 => {
			with(&base.push_next(&mut vk::VideoEncodeH264ProfileInfoKHR::default().std_profile_idc(H264_PROFILE)))
		}
		Codec::H265 => {
			with(&base.push_next(&mut vk::VideoEncodeH265ProfileInfoKHR::default().std_profile_idc(H265_PROFILE)))
		}
	}
}

/// What the driver encodes of a codec.
pub(crate) enum Capabilities {
	H264(vk::VideoEncodeH264CapabilitiesKHR<'static>),
	H265(vk::VideoEncodeH265CapabilitiesKHR<'static>),
}

/// The part of [`Capabilities`] both codecs share.
pub(crate) struct Common {
	pub(crate) qp: (i32, i32),
	pub(crate) references: u32,
	pub(crate) requires_gop_remaining: bool,
	pub(crate) max_level: u32,
}

impl Capabilities {
	pub(crate) fn new(codec: Codec) -> Self {
		match codec {
			Codec::H264 => Self::H264(Default::default()),
			Codec::H265 => Self::H265(Default::default()),
		}
	}

	pub(crate) fn chain<'a>(&'a mut self, caps: vk::VideoCapabilitiesKHR<'a>) -> vk::VideoCapabilitiesKHR<'a> {
		match self {
			Self::H264(codec) => caps.push_next(codec),
			Self::H265(codec) => caps.push_next(codec),
		}
	}

	pub(crate) fn common(&self) -> Common {
		match self {
			Self::H264(caps) => Common {
				qp: (caps.min_qp, caps.max_qp),
				references: caps.max_p_picture_l0_reference_count,
				requires_gop_remaining: caps.requires_gop_remaining_frames != 0,
				max_level: caps.max_level_idc,
			},
			Self::H265(caps) => Common {
				qp: (caps.min_qp, caps.max_qp),
				references: caps.max_p_picture_l0_reference_count,
				requires_gop_remaining: caps.requires_gop_remaining_frames != 0,
				max_level: caps.max_level_idc,
			},
		}
	}

	/// The syntax of a stream of `config` coded at `coded`.
	pub(crate) fn stream(&self, config: &Config, coded: vk::Extent2D, level: Level) -> Result<Stream, Error> {
		match self {
			Self::H264(caps) => {
				let cabac = caps
					.std_syntax_flags
					.contains(vk::VideoEncodeH264StdFlagsKHR::ENTROPY_CODING_MODE_FLAG_SET);
				H264::new(config, coded, level, cabac).map(Stream::H264)
			}
			Self::H265(caps) => H265::new(config, coded, level, tools(caps)?).map(Stream::H265),
		}
	}
}

/// The largest coding tree and widest transforms the driver has.
pub(crate) fn tools(caps: &vk::VideoEncodeH265CapabilitiesKHR<'_>) -> Result<api::H265Tools, Error> {
	use vk::VideoEncodeH265CtbSizeFlagsKHR as Ctb;
	use vk::VideoEncodeH265TransformBlockSizeFlagsKHR as Transform;
	let ctb_bits = u32::from(caps.ctb_sizes.contains(Ctb::TYPE_16))
		| (u32::from(caps.ctb_sizes.contains(Ctb::TYPE_32)) << 1)
		| (u32::from(caps.ctb_sizes.contains(Ctb::TYPE_64)) << 2);
	let transform_bits = u32::from(caps.transform_block_sizes.contains(Transform::TYPE_4))
		| (u32::from(caps.transform_block_sizes.contains(Transform::TYPE_8)) << 1)
		| (u32::from(caps.transform_block_sizes.contains(Transform::TYPE_16)) << 2)
		| (u32::from(caps.transform_block_sizes.contains(Transform::TYPE_32)) << 3);
	api::check_h265_tools(ctb_bits, transform_bits).map_err(|error| match error {
		api::ToolsError::NoBlockSizes => unsupported("the driver reports no H.265 block sizes"),
		api::ToolsError::DepthTooShallow => unsupported("the H.265 transform hierarchy cannot reach depth 3"),
	})
}

/// A picture that has been, or is being, encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Coded {
	/// The layer of the DPB image holding its reconstruction.
	pub(crate) slot: u8,
	/// Pictures since the IDR picture, itself 0.
	pub(crate) number: u32,
	pub(crate) poc: i32,
}

impl Coded {
	fn from_core(it: api::Coded) -> Self {
		Self {
			slot: it.slot,
			number: it.number,
			poc: it.poc,
		}
	}

	#[cfg(test)]
	pub(crate) fn idr(self) -> bool {
		self.number == 0
	}
}

/// The next picture of a stream, together with its deferred state commit.
pub(crate) enum Planned {
	H264(api::H264EncodeStep),
	H265(api::H265EncodeStep),
}

impl Planned {
	pub(crate) fn current(&self) -> Coded {
		match self {
			Self::H264(step) => Coded::from_core(step.current),
			Self::H265(step) => Coded::from_core(step.current),
		}
	}

	pub(crate) fn reference(&self) -> Option<Coded> {
		match self {
			Self::H264(step) => step.reference.map(Coded::from_core),
			Self::H265(step) => step.reference.map(Coded::from_core),
		}
	}
}

/// A stream's parameter sets and references. [`plan`](Self::plan) leaves it as it was, so a picture
/// that is never submitted changes nothing.
#[expect(
	clippy::large_enum_variant,
	reason = "one per stream, kept inline so construction and reset need no infallible allocation"
)]
pub(crate) enum Stream {
	H264(H264),
	H265(H265),
}

pub(crate) struct H264 {
	core: api::H264Stream,
}

pub(crate) struct H265 {
	core: api::H265Stream,
}

impl Stream {
	/// Plans the next picture without mutating `self`.
	pub(crate) fn plan(&self, idr: bool) -> Result<Planned, Error> {
		match self {
			Self::H264(stream) => stream.core.plan(idr).map(Planned::H264).map_err(codec_error),
			Self::H265(stream) => stream.core.plan(idr).map(Planned::H265).map_err(codec_error),
		}
	}

	/// Applies the state transition from a submitted [`Planned`] picture.
	pub(crate) fn commit(&mut self, planned: Planned) {
		match (self, planned) {
			(Self::H264(stream), Planned::H264(step)) => stream.core.commit(step.commit),
			(Self::H265(stream), Planned::H265(step)) => stream.core.commit(step.commit),
			_ => unreachable!("a stream commits only its own codec's planned step"),
		}
	}

	/// Fails unless `written`, the driver's parameter sets, still say what the encoder relies on.
	pub(crate) fn verify(&self, config: &Config, written: &[u8]) -> Result<(), Error> {
		let (w, h) = (config.width.get(), config.height.get());
		match self {
			Self::H264(stream) => stream.core.verify(w, h, written).map_err(codec_error),
			Self::H265(stream) => stream.core.verify(w, h, written).map_err(codec_error),
		}
	}
}

impl H264 {
	pub(crate) fn new(config: &Config, coded: vk::Extent2D, level: Level, cabac: bool) -> Result<Self, Error> {
		let core = api::H264Stream::new(
			config.width.get(),
			config.height.get(),
			coded.width,
			coded.height,
			config.framerate.numerator.get(),
			config.framerate.denominator.get(),
			level.idc,
			cabac,
			config.color.to_core(),
		)
		.map_err(codec_error)?;
		Ok(Self { core })
	}

	pub(crate) fn sets<T>(
		&self,
		level: StdVideoH264LevelIdc,
		with: impl FnOnce(&StdVideoH264SequenceParameterSet, &StdVideoH264PictureParameterSet) -> T,
	) -> Result<T, Error> {
		let (s, p) = self.core.sets(level).map_err(codec_error)?;
		let vui = s.vui.map(h264_vui);
		let mut set = std_video!(StdVideoH264SequenceParameterSet {
			profile_idc: H264_PROFILE,
			level_idc: s.level_idc,
			chroma_format_idc: StdVideoH264ChromaFormatIdc_STD_VIDEO_H264_CHROMA_FORMAT_IDC_420,
			seq_parameter_set_id: s.seq_parameter_set_id,
			log2_max_frame_num_minus4: s.log2_max_frame_num_minus4,
			pic_order_cnt_type: StdVideoH264PocType_STD_VIDEO_H264_POC_TYPE_0,
			log2_max_pic_order_cnt_lsb_minus4: s.log2_max_pic_order_cnt_lsb_minus4,
			max_num_ref_frames: s.max_num_ref_frames,
			pic_width_in_mbs_minus1: s.pic_width_in_mbs_minus1,
			pic_height_in_map_units_minus1: s.pic_height_in_map_units_minus1,
			frame_crop_left_offset: s.frame_crop_left_offset,
			frame_crop_right_offset: s.frame_crop_right_offset,
			frame_crop_top_offset: s.frame_crop_top_offset,
			frame_crop_bottom_offset: s.frame_crop_bottom_offset,
			pSequenceParameterSetVui: vui.as_ref().map_or(std::ptr::null(), std::ptr::from_ref),
		});
		set.flags.set_frame_mbs_only_flag(s.frame_mbs_only.into());
		set.flags.set_direct_8x8_inference_flag(s.direct_8x8_inference.into());
		set.flags.set_frame_cropping_flag(s.frame_cropping.into());
		set.flags.set_vui_parameters_present_flag(vui.is_some().into());
		let mut picture = std_video!(StdVideoH264PictureParameterSet {
			seq_parameter_set_id: p.seq_parameter_set_id,
			pic_parameter_set_id: p.pic_parameter_set_id,
			num_ref_idx_l0_default_active_minus1: p.num_ref_idx_l0_default_active_minus1,
			num_ref_idx_l1_default_active_minus1: p.num_ref_idx_l1_default_active_minus1,
			pic_init_qp_minus26: p.pic_init_qp_minus26,
			pic_init_qs_minus26: p.pic_init_qs_minus26,
			chroma_qp_index_offset: p.chroma_qp_index_offset,
			second_chroma_qp_index_offset: p.second_chroma_qp_index_offset,
		});
		picture.flags.set_entropy_coding_mode_flag(p.entropy_coding_mode.into());
		picture
			.flags
			.set_deblocking_filter_control_present_flag(p.deblocking_filter_control_present.into());
		Ok(with(&set, &picture))
	}
}

fn h264_vui(vui: api::H264VuiParams) -> StdVideoH264SequenceParameterSetVui {
	let mut std = std_video!(StdVideoH264SequenceParameterSetVui {
		video_format: vui.video_format,
		colour_primaries: vui.colour_primaries,
		transfer_characteristics: vui.transfer_characteristics,
		matrix_coefficients: vui.matrix_coefficients,
		num_units_in_tick: vui.num_units_in_tick,
		time_scale: vui.time_scale,
		max_num_reorder_frames: vui.max_num_reorder_frames,
		max_dec_frame_buffering: vui.max_dec_frame_buffering,
	});
	std.flags
		.set_video_signal_type_present_flag(vui.video_signal_type_present.into());
	std.flags.set_video_full_range_flag(vui.video_full_range.into());
	std.flags
		.set_color_description_present_flag(vui.color_description_present.into());
	std.flags.set_timing_info_present_flag(vui.timing_info_present.into());
	std.flags.set_fixed_frame_rate_flag(vui.fixed_frame_rate.into());
	std.flags
		.set_bitstream_restriction_flag(vui.bitstream_restriction.into());
	std
}

impl H265 {
	pub(crate) fn new(
		config: &Config,
		coded: vk::Extent2D,
		level: Level,
		tools: api::H265Tools,
	) -> Result<Self, Error> {
		let core = api::H265Stream::new(
			config.width.get(),
			config.height.get(),
			coded.width,
			coded.height,
			config.framerate.numerator.get(),
			config.framerate.denominator.get(),
			level.idc,
			tools,
			config.color.to_core(),
		)
		.map_err(codec_error)?;
		Ok(Self { core })
	}

	pub(crate) fn sets<T>(
		&self,
		level: StdVideoH265LevelIdc,
		with: impl FnOnce(
			&StdVideoH265VideoParameterSet,
			&StdVideoH265SequenceParameterSet,
			&StdVideoH265PictureParameterSet,
		) -> T,
	) -> T {
		let all = self.core.sets(level);
		let mut profile = std_video!(StdVideoH265ProfileTierLevel {
			general_profile_idc: H265_PROFILE,
			general_level_idc: all.ptl.general_level_idc,
		});
		let flags = &mut profile.flags;
		flags.set_general_tier_flag(all.ptl.general_tier_flag.into());
		flags.set_general_progressive_source_flag(all.ptl.general_progressive_source_flag.into());
		flags.set_general_interlaced_source_flag(all.ptl.general_interlaced_source_flag.into());
		flags.set_general_non_packed_constraint_flag(all.ptl.general_non_packed_constraint_flag.into());
		flags.set_general_frame_only_constraint_flag(all.ptl.general_frame_only_constraint_flag.into());
		let buffering = StdVideoH265DecPicBufMgr {
			max_latency_increase_plus1: all.buf_mgr.max_latency_increase_plus1,
			max_dec_pic_buffering_minus1: all.buf_mgr.max_dec_pic_buffering_minus1,
			max_num_reorder_pics: all.buf_mgr.max_num_reorder_pics,
		};
		let v = all.vps;
		let mut video = std_video!(StdVideoH265VideoParameterSet {
			vps_video_parameter_set_id: v.vps_video_parameter_set_id,
			vps_max_sub_layers_minus1: v.vps_max_sub_layers_minus1,
			vps_num_units_in_tick: v.num_units_in_tick,
			vps_time_scale: v.time_scale,
			vps_num_ticks_poc_diff_one_minus1: v.num_ticks_poc_diff_one_minus1,
			pDecPicBufMgr: &buffering,
			pProfileTierLevel: &profile,
		});
		video
			.flags
			.set_vps_temporal_id_nesting_flag(v.temporal_id_nesting_flag.into());
		video
			.flags
			.set_vps_sub_layer_ordering_info_present_flag(v.sub_layer_ordering_info_present_flag.into());
		video
			.flags
			.set_vps_timing_info_present_flag(v.timing_info_present.into());
		video
			.flags
			.set_vps_poc_proportional_to_timing_flag(v.poc_proportional_to_timing_flag.into());
		let s = all.sps;
		let vui = s.vui.map(h265_vui);
		let mut set = std_video!(StdVideoH265SequenceParameterSet {
			chroma_format_idc: StdVideoH265ChromaFormatIdc_STD_VIDEO_H265_CHROMA_FORMAT_IDC_420,
			pic_width_in_luma_samples: s.pic_width_in_luma_samples,
			pic_height_in_luma_samples: s.pic_height_in_luma_samples,
			sps_video_parameter_set_id: s.sps_video_parameter_set_id,
			sps_max_sub_layers_minus1: s.sps_max_sub_layers_minus1,
			sps_seq_parameter_set_id: s.sps_seq_parameter_set_id,
			log2_max_pic_order_cnt_lsb_minus4: s.log2_max_pic_order_cnt_lsb_minus4,
			log2_min_luma_coding_block_size_minus3: s.log2_min_luma_coding_block_size_minus3,
			log2_diff_max_min_luma_coding_block_size: s.log2_diff_max_min_luma_coding_block_size,
			log2_min_luma_transform_block_size_minus2: s.log2_min_luma_transform_block_size_minus2,
			log2_diff_max_min_luma_transform_block_size: s.log2_diff_max_min_luma_transform_block_size,
			max_transform_hierarchy_depth_inter: s.max_transform_hierarchy_depth_inter,
			max_transform_hierarchy_depth_intra: s.max_transform_hierarchy_depth_intra,
			conf_win_left_offset: s.conf_win_left_offset,
			conf_win_right_offset: s.conf_win_right_offset,
			conf_win_top_offset: s.conf_win_top_offset,
			conf_win_bottom_offset: s.conf_win_bottom_offset,
			pProfileTierLevel: &profile,
			pDecPicBufMgr: &buffering,
			pSequenceParameterSetVui: vui.as_ref().map_or(std::ptr::null(), std::ptr::from_ref),
		});
		let flags = &mut set.flags;
		flags.set_conformance_window_flag(s.conformance_window_flag.into());
		flags.set_sps_temporal_id_nesting_flag(s.temporal_id_nesting_flag.into());
		flags.set_sps_sub_layer_ordering_info_present_flag(s.sub_layer_ordering_info_present_flag.into());
		flags.set_amp_enabled_flag(s.amp_enabled_flag.into());
		flags.set_sample_adaptive_offset_enabled_flag(s.sample_adaptive_offset_enabled_flag.into());
		flags.set_sps_temporal_mvp_enabled_flag(s.temporal_mvp_enabled_flag.into());
		flags.set_strong_intra_smoothing_enabled_flag(s.strong_intra_smoothing_enabled_flag.into());
		flags.set_vui_parameters_present_flag(vui.is_some().into());
		with(&video, &set, &h265_pps(all.pps))
	}
}

fn h265_pps(p: api::H265PpsParams) -> StdVideoH265PictureParameterSet {
	let mut std = std_video!(StdVideoH265PictureParameterSet {
		pps_pic_parameter_set_id: p.pps_pic_parameter_set_id,
		pps_seq_parameter_set_id: p.pps_seq_parameter_set_id,
		sps_video_parameter_set_id: p.sps_video_parameter_set_id,
		num_extra_slice_header_bits: p.num_extra_slice_header_bits,
		num_ref_idx_l0_default_active_minus1: p.num_ref_idx_l0_default_active_minus1,
		num_ref_idx_l1_default_active_minus1: p.num_ref_idx_l1_default_active_minus1,
		init_qp_minus26: p.init_qp_minus26,
		diff_cu_qp_delta_depth: p.diff_cu_qp_delta_depth,
		pps_cb_qp_offset: p.pps_cb_qp_offset,
		pps_cr_qp_offset: p.pps_cr_qp_offset,
		log2_parallel_merge_level_minus2: p.log2_parallel_merge_level_minus2,
	});
	let flags = &mut std.flags;
	flags.set_sign_data_hiding_enabled_flag(p.sign_data_hiding_enabled_flag.into());
	flags.set_cabac_init_present_flag(p.cabac_init_present_flag.into());
	flags.set_constrained_intra_pred_flag(p.constrained_intra_pred_flag.into());
	flags.set_transform_skip_enabled_flag(p.transform_skip_enabled_flag.into());
	flags.set_cu_qp_delta_enabled_flag(p.cu_qp_delta_enabled_flag.into());
	flags.set_pps_loop_filter_across_slices_enabled_flag(p.loop_filter_across_slices_enabled_flag.into());
	std
}

fn h265_vui(vui: api::H265VuiParams) -> StdVideoH265SequenceParameterSetVui {
	let mut std = std_video!(StdVideoH265SequenceParameterSetVui {
		video_format: vui.video_format,
		colour_primaries: vui.colour_primaries,
		transfer_characteristics: vui.transfer_characteristics,
		matrix_coeffs: vui.matrix_coeffs,
		vui_num_units_in_tick: vui.num_units_in_tick,
		vui_time_scale: vui.time_scale,
		vui_num_ticks_poc_diff_one_minus1: vui.num_ticks_poc_diff_one_minus1,
		min_spatial_segmentation_idc: vui.min_spatial_segmentation_idc,
		max_bytes_per_pic_denom: vui.max_bytes_per_pic_denom,
		max_bits_per_min_cu_denom: vui.max_bits_per_min_cu_denom,
		log2_max_mv_length_horizontal: vui.log2_max_mv_length_horizontal,
		log2_max_mv_length_vertical: vui.log2_max_mv_length_vertical,
	});
	let flags = &mut std.flags;
	flags.set_video_signal_type_present_flag(vui.video_signal_type_present.into());
	flags.set_video_full_range_flag(vui.video_full_range_flag.into());
	flags.set_colour_description_present_flag(vui.colour_description_present_flag.into());
	flags.set_vui_timing_info_present_flag(vui.timing_info_present.into());
	flags.set_vui_poc_proportional_to_timing_flag(vui.poc_proportional_to_timing_flag.into());
	flags.set_bitstream_restriction_flag(vui.bitstream_restriction.into());
	flags.set_tiles_fixed_structure_flag(vui.tiles_fixed_structure_flag.into());
	flags.set_motion_vectors_over_pic_boundaries_flag(vui.motion_vectors_over_pic_boundaries_flag.into());
	flags.set_restricted_ref_pic_lists_flag(vui.restricted_ref_pic_lists_flag.into());
	std
}

/// Calls `with` with a rate-control structure to chain into beginning or controlling a coding scope.
pub(crate) fn rate_control(
	rate: api::Rate,
	codec: Codec,
	with: impl FnOnce(&mut vk::VideoEncodeRateControlInfoKHR<'_>),
) {
	let layer = vk::VideoEncodeRateControlLayerInfoKHR::default()
		.average_bitrate(rate.bitrate)
		.max_bitrate(rate.bitrate)
		.frame_rate_numerator(rate.fps_num)
		.frame_rate_denominator(rate.fps_den);
	let (buffer_ms, initial_ms) = api::rate_control_timing(rate.fps_num, rate.fps_den);
	let info = vk::VideoEncodeRateControlInfoKHR::default()
		.rate_control_mode(vk::VideoEncodeRateControlModeFlagsKHR::CBR)
		.virtual_buffer_size_in_ms(buffer_ms)
		.initial_virtual_buffer_size_in_ms(initial_ms);
	let (min, max) = (i32::from(rate.min_qp), i32::from(rate.max_qp));
	match codec {
		Codec::H264 => {
			let qp = |v| vk::VideoEncodeH264QpKHR::default().qp_i(v).qp_p(v).qp_b(v);
			let mut limits = vk::VideoEncodeH264RateControlLayerInfoKHR::default()
				.use_min_qp(true)
				.min_qp(qp(min))
				.use_max_qp(true)
				.max_qp(qp(max));
			let layers = [layer.push_next(&mut limits)];
			let mut gop = vk::VideoEncodeH264RateControlInfoKHR::default()
				.flags(
					vk::VideoEncodeH264RateControlFlagsKHR::REGULAR_GOP
						| vk::VideoEncodeH264RateControlFlagsKHR::REFERENCE_PATTERN_FLAT,
				)
				.gop_frame_count(rate.gop)
				.idr_period(rate.gop)
				.temporal_layer_count(1);
			let mut info = info.layers(&layers);
			info.p_next = std::ptr::from_mut(&mut gop).cast_const().cast();
			with(&mut info);
		}
		Codec::H265 => {
			let qp = |v| vk::VideoEncodeH265QpKHR::default().qp_i(v).qp_p(v).qp_b(v);
			let mut limits = vk::VideoEncodeH265RateControlLayerInfoKHR::default()
				.use_min_qp(true)
				.min_qp(qp(min))
				.use_max_qp(true)
				.max_qp(qp(max));
			let layers = [layer.push_next(&mut limits)];
			let mut gop = vk::VideoEncodeH265RateControlInfoKHR::default()
				.flags(
					vk::VideoEncodeH265RateControlFlagsKHR::REGULAR_GOP
						| vk::VideoEncodeH265RateControlFlagsKHR::REFERENCE_PATTERN_FLAT,
				)
				.gop_frame_count(rate.gop)
				.idr_period(rate.gop)
				.sub_layer_count(1);
			let mut info = info.layers(&layers);
			info.p_next = std::ptr::from_mut(&mut gop).cast_const().cast();
			with(&mut info);
		}
	}
}

fn h264_pic_type(kind: api::EncodePicType) -> StdVideoH264PictureType {
	match kind {
		api::EncodePicType::Idr => StdVideoH264PictureType_STD_VIDEO_H264_PICTURE_TYPE_IDR,
		api::EncodePicType::P => StdVideoH264PictureType_STD_VIDEO_H264_PICTURE_TYPE_P,
	}
}

pub(crate) fn h264_reference(it: api::H264RefInfo) -> StdVideoEncodeH264ReferenceInfo {
	std_video!(StdVideoEncodeH264ReferenceInfo {
		primary_pic_type: h264_pic_type(it.pic_type),
		FrameNum: it.frame_num,
		PicOrderCnt: it.poc,
	})
}

pub(crate) fn h264_lists(it: api::H264RefLists) -> StdVideoEncodeH264ReferenceListsInfo {
	std_video!(StdVideoEncodeH264ReferenceListsInfo {
		RefPicList0: it.ref_pic_list0,
		RefPicList1: it.ref_pic_list1,
	})
}

pub(crate) fn h264_picture(
	pic: api::H264PictureInfo,
	sl: api::H264SliceInfo,
) -> (StdVideoEncodeH264PictureInfo, StdVideoEncodeH264SliceHeader) {
	let mut info = std_video!(StdVideoEncodeH264PictureInfo {
		seq_parameter_set_id: pic.seq_parameter_set_id,
		pic_parameter_set_id: pic.pic_parameter_set_id,
		idr_pic_id: pic.idr_pic_id,
		primary_pic_type: h264_pic_type(pic.primary_pic_type),
		frame_num: pic.frame_num,
		PicOrderCnt: pic.poc,
	});
	info.flags.set_IdrPicFlag(pic.is_idr.into());
	info.flags.set_is_reference(pic.is_reference.into());
	let slice = std_video!(StdVideoEncodeH264SliceHeader {
		first_mb_in_slice: sl.first_mb_in_slice,
		slice_type: match sl.slice_type {
			api::EncodeSliceType::I => StdVideoH264SliceType_STD_VIDEO_H264_SLICE_TYPE_I,
			api::EncodeSliceType::P => StdVideoH264SliceType_STD_VIDEO_H264_SLICE_TYPE_P,
		},
		slice_alpha_c0_offset_div2: sl.slice_alpha_c0_offset_div2,
		slice_beta_offset_div2: sl.slice_beta_offset_div2,
		slice_qp_delta: sl.slice_qp_delta,
		cabac_init_idc: sl.cabac_init_idc,
		disable_deblocking_filter_idc: sl.disable_deblocking_filter_idc,
	});
	(info, slice)
}

fn h265_pic_type(kind: api::EncodePicType) -> StdVideoH265PictureType {
	match kind {
		api::EncodePicType::Idr => StdVideoH265PictureType_STD_VIDEO_H265_PICTURE_TYPE_IDR,
		api::EncodePicType::P => StdVideoH265PictureType_STD_VIDEO_H265_PICTURE_TYPE_P,
	}
}

pub(crate) fn h265_reference(it: api::H265RefInfo) -> StdVideoEncodeH265ReferenceInfo {
	std_video!(StdVideoEncodeH265ReferenceInfo {
		pic_type: h265_pic_type(it.pic_type),
		PicOrderCntVal: it.poc,
	})
}

pub(crate) fn h265_lists(it: api::H265RefLists) -> StdVideoEncodeH265ReferenceListsInfo {
	std_video!(StdVideoEncodeH265ReferenceListsInfo {
		RefPicList0: it.ref_pic_list0,
		RefPicList1: it.ref_pic_list1,
	})
}

pub(crate) fn h265_rps(it: api::H265RpsParams) -> StdVideoH265ShortTermRefPicSet {
	std_video!(StdVideoH265ShortTermRefPicSet {
		num_negative_pics: it.num_negative_pics,
		num_positive_pics: it.num_positive_pics,
		delta_poc_s0_minus1: it.delta_poc_s0_minus1,
		delta_poc_s1_minus1: it.delta_poc_s1_minus1,
		used_by_curr_pic_s0_flag: it.used_by_curr_pic_s0_flag,
		used_by_curr_pic_s1_flag: it.used_by_curr_pic_s1_flag,
	})
}

pub(crate) fn h265_picture(
	pic: api::H265PictureInfo,
	sl: api::H265SliceInfo,
) -> (StdVideoEncodeH265PictureInfo, StdVideoEncodeH265SliceSegmentHeader) {
	let mut info = std_video!(StdVideoEncodeH265PictureInfo {
		pic_type: h265_pic_type(pic.pic_type),
		sps_video_parameter_set_id: pic.sps_video_parameter_set_id,
		pps_seq_parameter_set_id: pic.pps_seq_parameter_set_id,
		pps_pic_parameter_set_id: pic.pps_pic_parameter_set_id,
		short_term_ref_pic_set_idx: pic.short_term_ref_pic_set_idx,
		PicOrderCntVal: pic.poc,
	});
	info.flags.set_is_reference(pic.is_reference.into());
	info.flags.set_IrapPicFlag(pic.is_irap.into());
	info.flags.set_pic_output_flag(pic.pic_output_flag.into());
	info.flags
		.set_no_output_of_prior_pics_flag(pic.no_output_of_prior_pics_flag.into());
	info.flags
		.set_short_term_ref_pic_set_sps_flag(pic.short_term_ref_pic_set_sps_flag.into());
	info.flags
		.set_slice_temporal_mvp_enabled_flag(pic.slice_temporal_mvp_enabled_flag.into());
	let mut slice = std_video!(StdVideoEncodeH265SliceSegmentHeader {
		slice_type: match sl.slice_type {
			api::EncodeSliceType::I => StdVideoH265SliceType_STD_VIDEO_H265_SLICE_TYPE_I,
			api::EncodeSliceType::P => StdVideoH265SliceType_STD_VIDEO_H265_SLICE_TYPE_P,
		},
		slice_segment_address: sl.slice_segment_address,
		collocated_ref_idx: sl.collocated_ref_idx,
		MaxNumMergeCand: sl.max_num_merge_cand,
		slice_cb_qp_offset: sl.slice_cb_qp_offset,
		slice_cr_qp_offset: sl.slice_cr_qp_offset,
		slice_beta_offset_div2: sl.slice_beta_offset_div2,
		slice_tc_offset_div2: sl.slice_tc_offset_div2,
		slice_qp_delta: sl.slice_qp_delta,
	});
	let flags = &mut slice.flags;
	flags.set_first_slice_segment_in_pic_flag(sl.first_slice_segment_in_pic_flag.into());
	flags.set_slice_sao_luma_flag(sl.slice_sao_luma_flag.into());
	flags.set_slice_sao_chroma_flag(sl.slice_sao_chroma_flag.into());
	flags.set_cabac_init_flag(sl.cabac_init_flag.into());
	flags.set_collocated_from_l0_flag(sl.collocated_from_l0_flag.into());
	flags.set_slice_deblocking_filter_disabled_flag(sl.slice_deblocking_filter_disabled_flag.into());
	flags.set_slice_loop_filter_across_slices_enabled_flag(sl.slice_loop_filter_across_slices_enabled_flag.into());
	(info, slice)
}
