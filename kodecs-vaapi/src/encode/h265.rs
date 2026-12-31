//! The H.265 half of the encoder: VA-API buffers that describe each picture,
//! using `kodecs-h265` for Main-profile parameter sets and slice headers.
//!
//! The headers from `kodecs-h265` are handed to the driver packed, so it
//! produces only the slice data. That is what ffmpeg's `hevc_vaapi` does, and
//! the path the Intel and AMD drivers are exercised on.
//! A driver must take the packed parameter sets, since VA's sequence parameters
//! cannot carry the conformance window or the VUI; one that does not take
//! packed slice headers writes them itself, from parameter buffers that
//! describe the same stream.
//!
//! The coding tools follow what the driver reports through
//! `VAConfigAttribEncHEVCFeatures` and `VAConfigAttribEncHEVCBlockSizes`: a
//! tool it supports or requires is on, and one it requires that this writer
//! does not emit fails the open. A driver that can predict only from
//! non-empty lists in both directions (`VA_PREDICTION_DIRECTION_BI_NOT_EMPTY`,
//! Intel's low-power encoder among them) gets each P picture as a generalized
//! B picture: a B slice whose list 1 repeats list 0.

use super::{Config, Error, Reference};
use crate::{
	bindings, Display, EncCodedBuffer, Picture, VAConfigAttrib, VAConfigAttribType, VAEncPackedHeaderType,
	VAEntrypoint, VAProfile, VA_ATTRIB_NOT_SUPPORTED, VA_ENC_PACKED_HEADER_SEQUENCE, VA_ENC_PACKED_HEADER_SLICE,
	VA_INVALID_ID, VA_PICTURE_HEVC_INVALID, VA_PICTURE_HEVC_RPS_ST_CURR_BEFORE, VA_PREDICTION_DIRECTION_BI_NOT_EMPTY,
};
use kodecs_h265::{PpsBuilder, SliceHeaderBuilder, SliceType, SpsBuilder, Tools as WriteTools, VpsBuilder};
use std::num::NonZeroU32;

/// NAL unit types, H.265 Table 7-1.
const TRAIL_R: u8 = 1;
const IDR_W_RADL: u8 = 19;

/// Slice types, H.265 Table 7-7.
const SLICE_B: u8 = 0;
const SLICE_P: u8 = 1;
const SLICE_I: u8 = 2;

/// `general_profile_idc` of the Main profile.
const MAIN: u8 = 1;

/// The QP the PPS opens each picture at; rate control moves off it per picture.
const INIT_QP: i32 = 26;

/// The VA profile this encoder opens.
pub(super) const PROFILE: VAProfile::Type = VAProfile::VAProfileHEVCMain;

/// How a feature of `VAConfigAttribValEncHEVCFeatures` is offered.
const UNSUPPORTED: u32 = 0;
const REQUIRED: u32 = 2;

/// The coding tools and block sizes a stream is written with, settled once from what the driver reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Tools {
	log2_min_cb: u32,
	log2_ctb: u32,
	log2_min_tb: u32,
	log2_max_tb: u32,
	depth_inter: u32,
	depth_intra: u32,
	amp: bool,
	sao: bool,
	temporal_mvp: bool,
	transform_skip: bool,
	cu_qp_delta: bool,
	/// Whether P pictures go out as B slices whose list 1 repeats list 0.
	gpb: bool,
}

impl Tools {
	/// What ffmpeg assumes of a driver too old to report its block sizes and features: the first Intel HEVC encoder's.
	const FALLBACK: Self = Self {
		log2_min_cb: 4,
		log2_ctb: 5,
		log2_min_tb: 2,
		log2_max_tb: 5,
		depth_inter: 3,
		depth_intra: 3,
		amp: true,
		sao: false,
		temporal_mvp: false,
		transform_skip: false,
		cu_qp_delta: true,
		gpb: false,
	};

	/// Returns the multiple, across and down, a frame is coded at: whole minimum coding blocks, and the driver's surface `alignment`.
	fn round(&self, alignment: (u32, u32)) -> (u32, u32) {
		let min_cb = 1 << self.log2_min_cb;
		(min_cb.max(alignment.0), min_cb.max(alignment.1))
	}

	/// Asks `display` what its H.265 Main encoder on `entrypoint` supports.
	///
	/// # Errors
	///
	/// Fails when the driver cannot be asked, when it predicts from no
	/// previous picture, and when it requires a tool this writer does not emit.
	fn query(display: &Display, entrypoint: VAEntrypoint::Type) -> Result<Self, Error> {
		let mut attrs = [
			VAConfigAttribType::VAConfigAttribEncHEVCFeatures,
			VAConfigAttribType::VAConfigAttribEncHEVCBlockSizes,
			VAConfigAttribType::VAConfigAttribEncMaxRefFrames,
			VAConfigAttribType::VAConfigAttribPredictionDirection,
		]
		.map(|type_| VAConfigAttrib { type_, value: 0 });
		display.get_config_attributes(PROFILE, entrypoint, &mut attrs)?;
		let reported = |index: usize| Some(attrs[index].value).filter(|&value| value != VA_ATTRIB_NOT_SUPPORTED);
		let (features, blocks, references, direction) = (reported(0), reported(1), reported(2), reported(3));

		let mut tools = Self::FALLBACK;
		if let Some(blocks) = blocks {
			let blocks = bindings::VAConfigAttribValEncHEVCBlockSizes { value: blocks };
			// Safe because both members of the union are plain integers over the same 32 bits.
			let blocks = unsafe { blocks.bits };
			tools.log2_ctb = blocks.log2_max_coding_tree_block_size_minus3() + 3;
			tools.log2_min_cb = blocks.log2_min_luma_coding_block_size_minus3() + 3;
			tools.log2_min_tb = blocks.log2_min_luma_transform_block_size_minus2() + 2;
			tools.log2_max_tb = blocks.log2_max_luma_transform_block_size_minus2() + 2;
			tools.depth_inter = blocks.max_max_transform_hierarchy_depth_inter();
			tools.depth_intra = blocks.max_max_transform_hierarchy_depth_intra();
		}
		if let Some(features) = features {
			let features = bindings::VAConfigAttribValEncHEVCFeatures { value: features };
			// Safe because both members of the union are plain integers over the same 32 bits.
			let features = unsafe { features.bits };
			tools.amp = features.amp() != UNSUPPORTED;
			tools.sao = features.sao() != UNSUPPORTED;
			tools.temporal_mvp = features.temporal_mvp() != UNSUPPORTED;
			tools.transform_skip = features.transform_skip() != UNSUPPORTED;
			tools.cu_qp_delta = features.cu_qp_delta() != UNSUPPORTED;
			for (name, offered) in [
				("separate colour planes", features.separate_colour_planes()),
				("scaling lists", features.scaling_lists()),
				("PCM", features.pcm()),
				("strong intra smoothing", features.strong_intra_smoothing()),
				("dependent slices", features.dependent_slices()),
				("sign data hiding", features.sign_data_hiding()),
				("constrained intra prediction", features.constrained_intra_pred()),
				("weighted prediction", features.weighted_prediction()),
				("transquant bypass", features.transquant_bypass()),
				("a disabled deblocking filter", features.deblocking_filter_disable()),
			] {
				if offered == REQUIRED {
					return Err(Error::Unsupported(format!(
						"the driver requires {name}, which this encoder does not write"
					)));
				}
			}
		}
		if tools.log2_min_cb > tools.log2_ctb
			|| tools.log2_min_tb > tools.log2_max_tb
			|| tools.log2_max_tb > tools.log2_ctb.min(5)
			|| tools.log2_min_tb >= tools.log2_min_cb
		{
			return Err(Error::Unsupported(format!(
				"the driver reports inconsistent H.265 block sizes: {tools:?}"
			)));
		}

		let (list0, list1) = match references {
			Some(value) => (value & 0xffff, value >> 16 & 0xffff),
			None => (1, 0),
		};
		if list0 == 0 {
			return Err(Error::Unsupported(
				"the driver's H.265 encoder predicts from no reference picture".into(),
			));
		}
		tools.gpb =
			list1 > 0 && direction.is_some_and(|direction| direction & VA_PREDICTION_DIRECTION_BI_NOT_EMPTY != 0);
		Ok(tools)
	}
}

/// An H.265 stream's settled parameters: everything per picture derives from these.
pub(super) struct Stream {
	tools: Tools,
	/// The coded size: the frame rounded up to whole minimum coding blocks and to the driver's surface alignment.
	coded: (u32, u32),
	level_idc: u8,
	/// The VPS, SPS, and PPS, each behind a start code, sent ahead of every IDR.
	headers: Vec<u8>,
}

impl Stream {
	/// Settles the parameters for `config` on `display`'s encoder at `entrypoint`.
	///
	/// # Errors
	///
	/// Fails as [`Tools::query`] does, and for a frame too large for any level.
	pub(super) fn new(
		display: &Display,
		entrypoint: VAEntrypoint::Type,
		attrs: &[bindings::VASurfaceAttrib],
		config: &Config,
	) -> Result<Self, Error> {
		let tools = Tools::query(display, entrypoint)?;
		Self::with_tools(tools, super::alignment(attrs), config)
	}

	/// `alignment` is the driver's surface alignment, in samples across and down.
	fn with_tools(tools: Tools, alignment: (u32, u32), config: &Config) -> Result<Self, Error> {
		let round = tools.round(alignment);
		let coded = config
			.width
			.checked_next_multiple_of(round.0)
			.zip(config.height.checked_next_multiple_of(round.1))
			.ok_or_else(|| {
				Error::Limit(format!(
					"a {}x{} frame overflows once rounded up to a multiple of {}x{}",
					config.width, config.height, round.0, round.1
				))
			})?;
		let level_idc = level(coded, config.framerate).ok_or_else(|| {
			Error::Limit(format!(
				"{}x{} at {} fps exceeds every H.265 level",
				coded.0, coded.1, config.framerate
			))
		})?;
		let mut stream = Self {
			tools,
			coded,
			level_idc,
			headers: Vec::new(),
		};
		let header_tools = stream.header_tools();
		let framerate = NonZeroU32::new(config.framerate.max(1)).unwrap_or(NonZeroU32::MIN);
		stream.headers = [
			VpsBuilder::new(level_idc).framerate(framerate).build()?.into_bytes(),
			SpsBuilder::new(level_idc, header_tools)
				.resolution(stream.coded.0, stream.coded.1, config.width, config.height)
				.framerate(framerate)
				.colour(
					config.color.vui().0,
					config.color.vui().1,
					config.color.vui().2,
					config.color.full_range,
				)
				.build()?
				.into_bytes(),
			PpsBuilder::new(header_tools).build()?.into_bytes(),
		]
		.concat();
		Ok(stream)
	}

	/// Returns the coded size: what the context, the reconstructed surfaces, and the SPS are sized to.
	pub(super) fn coded(&self) -> (u32, u32) {
		self.coded
	}

	/// Adds the VA buffers for one picture, in the order the driver takes them: sequence, picture, slice, then packed headers.
	pub(super) fn buffers<T>(
		&self,
		picture_out: &mut Picture<crate::PictureNew, T>,
		config: &Config,
		picture: &super::PictureInfo<'_>,
		packed: u32,
	) -> Result<(), Error> {
		let tools = &self.tools;
		let poc = picture.count as i32;
		let current = bindings::VAPictureHEVC {
			picture_id: picture.recon,
			pic_order_cnt: poc,
			flags: 0,
			va_reserved: Default::default(),
		};
		let reference = picture
			.reference
			.map(|Reference { surface, count }| bindings::VAPictureHEVC {
				picture_id: surface,
				pic_order_cnt: count as i32,
				flags: VA_PICTURE_HEVC_RPS_ST_CURR_BEFORE,
				va_reserved: Default::default(),
			});
		let slice_type = match (reference.is_some(), tools.gpb) {
			(false, _) => SLICE_I,
			(true, false) => SLICE_P,
			(true, true) => SLICE_B,
		};
		let nal_type = if picture.idr { IDR_W_RADL } else { TRAIL_R };

		let sequence = self.sequence_parameters(config, picture.bitrate);
		let pic = self.picture_parameters(picture.coded, current, reference.as_ref(), nal_type);
		let slice = self.slice_parameters(slice_type, reference.as_ref());
		picture_out.add_param(&sequence)?;
		picture_out.add_param(&pic)?;
		picture_out.add_param(&slice)?;
		if picture.idr && packed & VA_ENC_PACKED_HEADER_SEQUENCE != 0 {
			super::packed_header(
				picture_out,
				VAEncPackedHeaderType::VAEncPackedHeaderSequence,
				&self.headers,
				self.headers.len() * 8,
			)?;
		}
		if packed & VA_ENC_PACKED_HEADER_SLICE != 0 {
			let header = self.slice_header(nal_type, slice_type, picture.count)?;
			super::packed_header(
				picture_out,
				VAEncPackedHeaderType::VAEncPackedHeaderSlice,
				header.bytes(),
				header.bit_length() as usize,
			)?;
		}
		Ok(())
	}

	fn ctb_count(&self) -> u32 {
		let ctb = 1 << self.tools.log2_ctb;
		self.coded.0.div_ceil(ctb) * self.coded.1.div_ceil(ctb)
	}

	fn header_tools(&self) -> WriteTools {
		WriteTools {
			log2_min_cb: self.tools.log2_min_cb,
			log2_ctb: self.tools.log2_ctb,
			log2_min_tb: self.tools.log2_min_tb,
			log2_max_tb: self.tools.log2_max_tb,
			depth_inter: self.tools.depth_inter,
			depth_intra: self.tools.depth_intra,
			amp: self.tools.amp,
			sao: self.tools.sao,
			temporal_mvp: self.tools.temporal_mvp,
			transform_skip: self.tools.transform_skip,
			cu_qp_delta: self.tools.cu_qp_delta,
		}
	}

	fn sequence_parameters(&self, config: &Config, bitrate: u32) -> bindings::VAEncSequenceParameterBufferHEVC {
		let tools = &self.tools;
		let fields = {
			let mut bits = bindings::_VAEncSequenceParameterBufferHEVC__bindgen_ty_1__bindgen_ty_1::default();
			bits.set_chroma_format_idc(1);
			bits.set_separate_colour_plane_flag(0);
			bits.set_bit_depth_luma_minus8(0);
			bits.set_bit_depth_chroma_minus8(0);
			bits.set_scaling_list_enabled_flag(0);
			bits.set_strong_intra_smoothing_enabled_flag(0);
			bits.set_amp_enabled_flag(tools.amp as u32);
			bits.set_sample_adaptive_offset_enabled_flag(tools.sao as u32);
			bits.set_pcm_enabled_flag(0);
			bits.set_pcm_loop_filter_disabled_flag(0);
			bits.set_sps_temporal_mvp_enabled_flag(tools.temporal_mvp as u32);
			bits.set_low_delay_seq(0);
			bits.set_hierachical_flag(0);
			bindings::_VAEncSequenceParameterBufferHEVC__bindgen_ty_1 { bits }
		};
		bindings::VAEncSequenceParameterBufferHEVC {
			general_profile_idc: MAIN,
			general_level_idc: self.level_idc,
			general_tier_flag: 0,
			intra_period: config.gop.get(),
			intra_idr_period: config.gop.get(),
			ip_period: 1,
			bits_per_second: bitrate,
			pic_width_in_luma_samples: self.coded.0 as u16,
			pic_height_in_luma_samples: self.coded.1 as u16,
			seq_fields: fields,
			log2_min_luma_coding_block_size_minus3: (tools.log2_min_cb - 3) as u8,
			log2_diff_max_min_luma_coding_block_size: (tools.log2_ctb - tools.log2_min_cb) as u8,
			log2_min_transform_block_size_minus2: (tools.log2_min_tb - 2) as u8,
			log2_diff_max_min_transform_block_size: (tools.log2_max_tb - tools.log2_min_tb) as u8,
			max_transform_hierarchy_depth_inter: tools.depth_inter as u8,
			max_transform_hierarchy_depth_intra: tools.depth_intra as u8,
			pcm_sample_bit_depth_luma_minus1: 0,
			pcm_sample_bit_depth_chroma_minus1: 0,
			log2_min_pcm_luma_coding_block_size_minus3: 0,
			log2_max_pcm_luma_coding_block_size_minus3: 0,
			vui_parameters_present_flag: 0,
			vui_fields: bindings::_VAEncSequenceParameterBufferHEVC__bindgen_ty_2 { value: 0 },
			aspect_ratio_idc: 0,
			sar_width: 0,
			sar_height: 0,
			vui_num_units_in_tick: 0,
			vui_time_scale: 0,
			min_spatial_segmentation_idc: 0,
			max_bytes_per_pic_denom: 0,
			max_bits_per_min_cu_denom: 0,
			scc_fields: bindings::_VAEncSequenceParameterBufferHEVC__bindgen_ty_3 { value: 0 },
			va_reserved: Default::default(),
		}
	}

	fn picture_parameters(
		&self,
		coded: &EncCodedBuffer,
		current: bindings::VAPictureHEVC,
		reference: Option<&bindings::VAPictureHEVC>,
		nal_type: u8,
	) -> bindings::VAEncPictureParameterBufferHEVC {
		let tools = &self.tools;
		let idr = nal_type == IDR_W_RADL;
		let fields = {
			let mut bits = bindings::_VAEncPictureParameterBufferHEVC__bindgen_ty_1__bindgen_ty_1::default();
			bits.set_idr_pic_flag(idr as u32);
			bits.set_coding_type(if reference.is_some() { 2 } else { 1 });
			bits.set_reference_pic_flag(1);
			bits.set_dependent_slice_segments_enabled_flag(0);
			bits.set_sign_data_hiding_enabled_flag(0);
			bits.set_constrained_intra_pred_flag(0);
			bits.set_transform_skip_enabled_flag(tools.transform_skip as u32);
			bits.set_cu_qp_delta_enabled_flag(tools.cu_qp_delta as u32);
			bits.set_weighted_pred_flag(0);
			bits.set_weighted_bipred_flag(0);
			bits.set_transquant_bypass_enabled_flag(0);
			bits.set_tiles_enabled_flag(0);
			bits.set_entropy_coding_sync_enabled_flag(0);
			bits.set_loop_filter_across_tiles_enabled_flag(0);
			bits.set_pps_loop_filter_across_slices_enabled_flag(1);
			bits.set_scaling_list_data_present_flag(0);
			bits.set_screen_content_flag(0);
			bits.set_enable_gpu_weighted_prediction(0);
			bits.set_no_output_of_prior_pics_flag(0);
			bindings::_VAEncPictureParameterBufferHEVC__bindgen_ty_1 { bits }
		};
		let mut references = [invalid(); 15];
		if let Some(reference) = reference {
			references[0] = *reference;
		}
		bindings::VAEncPictureParameterBufferHEVC {
			decoded_curr_pic: current,
			reference_frames: references,
			coded_buf: coded.id(),
			collocated_ref_pic_index: if tools.temporal_mvp { 0 } else { 0xff },
			last_picture: 0,
			pic_init_qp: INIT_QP as u8,
			diff_cu_qp_delta_depth: self.diff_cu_qp_delta_depth() as u8,
			pps_cb_qp_offset: 0,
			pps_cr_qp_offset: 0,
			num_tile_columns_minus1: 0,
			num_tile_rows_minus1: 0,
			column_width_minus1: [0; 19],
			row_height_minus1: [0; 21],
			log2_parallel_merge_level_minus2: 0,
			ctu_max_bitsize_allowed: 0,
			num_ref_idx_l0_default_active_minus1: 0,
			num_ref_idx_l1_default_active_minus1: 0,
			slice_pic_parameter_set_id: 0,
			nal_unit_type: nal_type,
			pic_fields: fields,
			hierarchical_level_plus1: 0,
			va_byte_reserved: 0,
			scc_fields: bindings::_VAEncPictureParameterBufferHEVC__bindgen_ty_2 { value: 0 },
			va_reserved: Default::default(),
		}
	}

	fn slice_parameters(
		&self,
		slice_type: u8,
		reference: Option<&bindings::VAPictureHEVC>,
	) -> bindings::VAEncSliceParameterBufferHEVC {
		let tools = &self.tools;
		let mut list0 = [invalid(); 15];
		let mut list1 = [invalid(); 15];
		if let Some(reference) = reference {
			list0[0] = *reference;
			if slice_type == SLICE_B {
				list1[0] = *reference;
			}
		}
		let fields = {
			let mut bits = bindings::_VAEncSliceParameterBufferHEVC__bindgen_ty_1__bindgen_ty_1::default();
			bits.set_last_slice_of_pic_flag(1);
			bits.set_dependent_slice_segment_flag(0);
			bits.set_colour_plane_id(0);
			bits.set_slice_temporal_mvp_enabled_flag((tools.temporal_mvp && reference.is_some()) as u32);
			bits.set_slice_sao_luma_flag(tools.sao as u32);
			bits.set_slice_sao_chroma_flag(tools.sao as u32);
			bits.set_num_ref_idx_active_override_flag(0);
			bits.set_mvd_l1_zero_flag(0);
			bits.set_cabac_init_flag(0);
			bits.set_slice_deblocking_filter_disabled_flag(0);
			bits.set_slice_loop_filter_across_slices_enabled_flag(0);
			bits.set_collocated_from_l0_flag(1);
			bindings::_VAEncSliceParameterBufferHEVC__bindgen_ty_1 { bits }
		};
		bindings::VAEncSliceParameterBufferHEVC {
			slice_segment_address: 0,
			num_ctu_in_slice: self.ctb_count(),
			slice_type,
			slice_pic_parameter_set_id: 0,
			num_ref_idx_l0_active_minus1: 0,
			num_ref_idx_l1_active_minus1: 0,
			ref_pic_list0: list0,
			ref_pic_list1: list1,
			luma_log2_weight_denom: 0,
			delta_chroma_log2_weight_denom: 0,
			delta_luma_weight_l0: [0; 15],
			luma_offset_l0: [0; 15],
			delta_chroma_weight_l0: [[0; 2]; 15],
			chroma_offset_l0: [[0; 2]; 15],
			delta_luma_weight_l1: [0; 15],
			luma_offset_l1: [0; 15],
			delta_chroma_weight_l1: [[0; 2]; 15],
			chroma_offset_l1: [[0; 2]; 15],
			max_num_merge_cand: 5,
			slice_qp_delta: 0,
			slice_cb_qp_offset: 0,
			slice_cr_qp_offset: 0,
			slice_beta_offset_div2: 0,
			slice_tc_offset_div2: 0,
			slice_fields: fields,
			pred_weight_table_bit_offset: 0,
			pred_weight_table_bit_length: 0,
			va_reserved: Default::default(),
		}
	}

	fn diff_cu_qp_delta_depth(&self) -> u32 {
		match self.tools.cu_qp_delta {
			true => self.tools.log2_ctb - self.tools.log2_min_cb,
			false => 0,
		}
	}

	fn slice_header(&self, nal_type: u8, slice_type: u8, count: u32) -> Result<kodecs_h265::EncodedHeader, Error> {
		let slice_type = match slice_type {
			SLICE_B => SliceType::B,
			SLICE_P => SliceType::P,
			SLICE_I => SliceType::I,
			_ => return Err(Error::Invalid(format!("invalid H.265 slice type {slice_type}"))),
		};
		Ok(SliceHeaderBuilder::new(nal_type, slice_type, self.header_tools())
			.count(count)
			.build()?)
	}
}

/// Returns an empty reference slot.
fn invalid() -> bindings::VAPictureHEVC {
	bindings::VAPictureHEVC {
		picture_id: VA_INVALID_ID,
		pic_order_cnt: 0,
		flags: VA_PICTURE_HEVC_INVALID,
		va_reserved: Default::default(),
	}
}

/// Returns the multiple, across and down, the encoder on `display` at `entrypoint`, codes a frame's size at.
///
/// # Errors
///
/// Fails as [`Tools::query`] does.
pub(super) fn round(
	display: &Display,
	entrypoint: VAEntrypoint::Type,
	attrs: &[bindings::VASurfaceAttrib],
) -> Result<(u32, u32), Error> {
	Ok(Tools::query(display, entrypoint)?.round(super::alignment(attrs)))
}

/// Returns `general_level_idc` for the lowest Main tier level whose picture size and sample rate cover a `coded` picture at `framerate`.
///
/// Only those limits, as for H.264: the level's maximum bitrate is not
/// checked, since the bitrate can change while the SPS cannot.
fn level((width, height): (u32, u32), framerate: u32) -> Option<u8> {
	// H.265 Table A.8: (level_idc, MaxLumaPs, MaxLumaSr).
	const LEVELS: [(u8, u64, u64); 13] = [
		(30, 36_864, 552_960),
		(60, 122_880, 3_686_400),
		(63, 245_760, 7_372_800),
		(90, 552_960, 16_588_800),
		(93, 983_040, 33_177_600),
		(120, 2_228_224, 66_846_720),
		(123, 2_228_224, 133_693_440),
		(150, 8_912_896, 267_386_880),
		(153, 8_912_896, 534_773_760),
		(156, 8_912_896, 1_069_547_520),
		(180, 35_651_584, 1_069_547_520),
		(183, 35_651_584, 2_139_095_040),
		(186, 35_651_584, 4_278_190_080),
	];
	let size = u64::from(width) * u64::from(height);
	let rate = size * u64::from(framerate.max(1));
	// A.4.1: neither side may exceed sqrt(8 * MaxLumaPs).
	let side = u64::from(width.max(height)).pow(2);
	LEVELS
		.into_iter()
		.find(|&(_, max_size, max_rate)| size <= max_size && side <= 8 * max_size && rate <= max_rate)
		.map(|(level, _, _)| level)
}

#[cfg(test)]
mod tests {
	use super::*;
	use kodecs_h265::{PpsBuilder, SliceHeaderBuilder, SliceType, SpsBuilder, Tools as WriteTools, VpsBuilder};

	#[derive(Default)]
	struct LegacyRbsp {
		bytes: Vec<u8>,
		current: u8,
		filled: u32,
	}

	impl LegacyRbsp {
		fn bits(&mut self, count: u32, value: u32) {
			for bit in (0..count).rev() {
				self.flag(value >> bit & 1 != 0);
			}
		}

		fn flag(&mut self, value: bool) {
			self.current |= (value as u8) << (7 - self.filled);
			self.filled += 1;
			if self.filled == 8 {
				self.bytes.push(self.current);
				self.current = 0;
				self.filled = 0;
			}
		}

		fn ue(&mut self, value: u32) {
			let coded = u64::from(value) + 1;
			let length = 64 - coded.leading_zeros();
			self.bits(length - 1, 0);
			for bit in (0..length).rev() {
				self.flag(coded >> bit & 1 != 0);
			}
		}

		fn se(&mut self, value: i32) {
			let mapped = if value > 0 {
				2 * value.unsigned_abs() - 1
			} else {
				2 * value.unsigned_abs()
			};
			self.ue(mapped);
		}

		fn trailing(&mut self) {
			self.flag(true);
			while self.filled != 0 {
				self.flag(false);
			}
		}

		fn finish(self) -> Vec<u8> {
			self.bytes
		}
	}

	fn legacy_nal(kind: u8, rbsp: &[u8]) -> Vec<u8> {
		let mut out = vec![0, 0, 0, 1, kind << 1, 1];
		kodecs_h264::escape(rbsp, &mut out);
		out
	}

	fn legacy_profile(w: &mut LegacyRbsp, level: u8) {
		w.bits(2, 0);
		w.flag(false);
		w.bits(5, 1);
		w.bits(32, 1 << (31 - 1) | 1 << (31 - 2));
		w.flag(true);
		w.flag(false);
		w.flag(true);
		w.flag(true);
		w.bits(32, 0);
		w.bits(12, 0);
		w.bits(8, level.into());
	}

	fn legacy_ordering(w: &mut LegacyRbsp) {
		w.ue(1);
		w.ue(0);
		w.ue(0);
	}

	fn legacy_timing(w: &mut LegacyRbsp, framerate: u32) {
		w.bits(32, 1);
		w.bits(32, framerate.max(1));
		w.flag(true);
		w.ue(0);
	}

	fn legacy_vps(level: u8, framerate: u32) -> Vec<u8> {
		let mut w = LegacyRbsp::default();
		w.bits(4, 0);
		w.flag(true);
		w.flag(true);
		w.bits(6, 0);
		w.bits(3, 0);
		w.flag(true);
		w.bits(16, 0xffff);
		legacy_profile(&mut w, level);
		w.flag(false);
		legacy_ordering(&mut w);
		w.bits(6, 0);
		w.ue(0);
		w.flag(true);
		legacy_timing(&mut w, framerate);
		w.ue(0);
		w.flag(false);
		w.trailing();
		legacy_nal(32, &w.finish())
	}

	fn legacy_sps(
		tools: Tools,
		coded: (u32, u32),
		visible: (u32, u32),
		level: u8,
		framerate: u32,
		colour: (u8, u8, u8, bool),
	) -> Vec<u8> {
		let mut w = LegacyRbsp::default();
		w.bits(4, 0);
		w.bits(3, 0);
		w.flag(true);
		legacy_profile(&mut w, level);
		w.ue(0);
		w.ue(1);
		w.ue(coded.0);
		w.ue(coded.1);
		let crop = (coded.0 - visible.0, coded.1 - visible.1);
		w.flag(crop != (0, 0));
		if crop != (0, 0) {
			w.ue(0);
			w.ue(crop.0 / 2);
			w.ue(0);
			w.ue(crop.1 / 2);
		}
		w.ue(0);
		w.ue(0);
		w.ue(8);
		w.flag(false);
		legacy_ordering(&mut w);
		w.ue(tools.log2_min_cb - 3);
		w.ue(tools.log2_ctb - tools.log2_min_cb);
		w.ue(tools.log2_min_tb - 2);
		w.ue(tools.log2_max_tb - tools.log2_min_tb);
		w.ue(tools.depth_inter);
		w.ue(tools.depth_intra);
		w.flag(false);
		w.flag(tools.amp);
		w.flag(tools.sao);
		w.flag(false);
		w.ue(0);
		w.flag(false);
		w.flag(tools.temporal_mvp);
		w.flag(false);
		w.flag(true);
		w.flag(false);
		w.flag(false);
		w.flag(true);
		w.bits(3, 5);
		w.flag(colour.3);
		w.flag(true);
		w.bits(8, colour.0.into());
		w.bits(8, colour.1.into());
		w.bits(8, colour.2.into());
		w.flag(false);
		w.flag(false);
		w.flag(false);
		w.flag(false);
		w.flag(false);
		w.flag(true);
		legacy_timing(&mut w, framerate);
		w.flag(false);
		w.flag(true);
		w.flag(false);
		w.flag(true);
		w.flag(true);
		w.ue(0);
		w.ue(0);
		w.ue(0);
		w.ue(15);
		w.ue(15);
		w.flag(false);
		w.trailing();
		legacy_nal(33, &w.finish())
	}

	fn legacy_pps(tools: Tools) -> Vec<u8> {
		let mut w = LegacyRbsp::default();
		w.ue(0);
		w.ue(0);
		w.flag(false);
		w.flag(false);
		w.bits(3, 0);
		w.flag(false);
		w.flag(false);
		w.ue(0);
		w.ue(0);
		w.se(0);
		w.flag(false);
		w.flag(tools.transform_skip);
		w.flag(tools.cu_qp_delta);
		if tools.cu_qp_delta {
			w.ue(tools.log2_ctb - tools.log2_min_cb);
		}
		w.se(0);
		w.se(0);
		w.flag(false);
		w.flag(false);
		w.flag(false);
		w.flag(false);
		w.flag(false);
		w.flag(false);
		w.flag(true);
		w.flag(false);
		w.flag(false);
		w.flag(false);
		w.ue(0);
		w.flag(false);
		w.flag(false);
		w.trailing();
		legacy_nal(34, &w.finish())
	}

	fn legacy_slice(tools: Tools, nal_type: u8, slice_type: u8, count: u32) -> Vec<u8> {
		let mut w = LegacyRbsp::default();
		w.flag(true);
		if nal_type == IDR_W_RADL {
			w.flag(false);
		}
		w.ue(0);
		w.ue(slice_type.into());
		if nal_type != IDR_W_RADL {
			w.bits(12, count & ((1 << 12) - 1));
			w.flag(false);
			w.ue(1);
			w.ue(0);
			w.ue(0);
			w.flag(true);
			if tools.temporal_mvp {
				w.flag(true);
			}
		}
		if tools.sao {
			w.flag(true);
			w.flag(true);
		}
		if slice_type != SLICE_I {
			w.flag(false);
			if slice_type == SLICE_B {
				w.flag(false);
			}
			if tools.temporal_mvp && slice_type == SLICE_B {
				w.flag(true);
			}
			w.ue(0);
		}
		w.se(0);
		w.flag(false);
		w.trailing();
		legacy_nal(nal_type, &w.finish())
	}

	fn write_tools(tools: Tools) -> WriteTools {
		WriteTools {
			log2_min_cb: tools.log2_min_cb,
			log2_ctb: tools.log2_ctb,
			log2_min_tb: tools.log2_min_tb,
			log2_max_tb: tools.log2_max_tb,
			depth_inter: tools.depth_inter,
			depth_intra: tools.depth_intra,
			amp: tools.amp,
			sao: tools.sao,
			temporal_mvp: tools.temporal_mvp,
			transform_skip: tools.transform_skip,
			cu_qp_delta: tools.cu_qp_delta,
		}
	}

	#[test]
	fn migrated_headers_match_the_legacy_writer_for_all_tools_and_colours() {
		let visible = (1278, 734);
		let colours = [(6, 1, 6, false), (6, 1, 6, true), (1, 1, 1, false), (1, 1, 1, true)];
		// The native test covers the full cross-product. Miri executes every allocation and
		// bit operation in both writers, so keep representative boundary values there and
		// leave the exhaustive generated-writer cases to Rattle's test matrix.
		let min_cb_values: &[u32] = if cfg!(miri) { &[3] } else { &[3, 4, 5, 6] };
		let depth_values: &[u32] = if cfg!(miri) { &[0, 3] } else { &[0, 1, 2, 3] };
		for &min_cb in min_cb_values {
			let coded = (1280, 736u32.next_multiple_of(1 << min_cb));
			let ctb_end = if cfg!(miri) { min_cb } else { 6 };
			for ctb in min_cb..=ctb_end {
				let min_tb_end = if cfg!(miri) { 2 } else { min_cb - 1 };
				for min_tb in 2..=min_tb_end {
					for max_tb in min_tb..=ctb.min(5) {
						for &depth_inter in depth_values {
							for &depth_intra in depth_values {
								for amp in [false, true] {
									for sao in [false, true] {
										for temporal_mvp in [false, true] {
											for transform_skip in [false, true] {
												for cu_qp_delta in [false, true] {
													let tools = Tools {
														log2_min_cb: min_cb,
														log2_ctb: ctb,
														log2_min_tb: min_tb,
														log2_max_tb: max_tb,
														depth_inter,
														depth_intra,
														amp,
														sao,
														temporal_mvp,
														transform_skip,
														cu_qp_delta,
														gpb: false,
													};
													let writer_tools = write_tools(tools);
													let vps = VpsBuilder::new(93)
														.framerate(NonZeroU32::new(30).unwrap())
														.build()
														.unwrap()
														.into_bytes();
													assert_eq!(vps, legacy_vps(93, 30));
													for colour in colours {
														let sps = SpsBuilder::new(93, writer_tools)
															.resolution(coded.0, coded.1, visible.0, visible.1)
															.framerate(NonZeroU32::new(30).unwrap())
															.colour(colour.0, colour.1, colour.2, colour.3)
															.build()
															.unwrap()
															.into_bytes();
														assert_eq!(
															sps,
															legacy_sps(tools, coded, visible, 93, 30, colour)
														);
													}
													let pps =
														PpsBuilder::new(writer_tools).build().unwrap().into_bytes();
													assert_eq!(pps, legacy_pps(tools));
													for (nal_type, slice_type) in
														[(IDR_W_RADL, SLICE_I), (TRAIL_R, SLICE_P), (TRAIL_R, SLICE_B)]
													{
														let actual_type = match slice_type {
															SLICE_I => SliceType::I,
															SLICE_P => SliceType::P,
															_ => SliceType::B,
														};
														let slice = SliceHeaderBuilder::new(
															nal_type,
															actual_type,
															writer_tools,
														)
														.count(17)
														.build()
														.unwrap()
														.into_bytes();
														assert_eq!(
															slice,
															legacy_slice(tools, nal_type, slice_type, 17)
														);
													}
												}
											}
										}
									}
								}
							}
						}
					}
				}
			}
		}
	}

	#[test]
	fn the_level_covers_the_picture_size_and_sample_rate() {
		assert_eq!(level((640, 360), 30), Some(63));
		assert_eq!(level((1280, 720), 30), Some(93));
		assert_eq!(level((1920, 1080), 30), Some(120));
		assert_eq!(level((1920, 1080), 60), Some(123));
		assert_eq!(level((3840, 2160), 30), Some(150));
		assert_eq!(level((3840, 2160), 60), Some(153));
		// A sliver within level 3's area but longer than its widest side, and level 3.1's.
		assert_eq!(level((4096, 64), 30), Some(120));
		assert_eq!(level((16384, 16384), 30), None);
	}

	#[test]
	fn an_unknown_framerate_still_builds_the_parameter_sets() {
		use crate::mock::{Mock, State};

		let (display, _mock) = Mock::open(State::default());
		let config = Config {
			codec: crate::Codec::H265,
			framerate: 0,
			..crate::testing::encode_config(640, 480, 1_000_000, 30)
		};
		let build = |config: &Config| {
			Stream::new(&display, VAEntrypoint::VAEntrypointEncSlice, &[], config)
				.unwrap()
				.headers
		};
		let headers = build(&config);
		assert!(!headers.is_empty());
		assert_eq!(headers, build(&Config { framerate: 1, ..config }));
	}

	#[test]
	fn a_size_past_u32_once_rounded_up_is_refused() {
		for (width, height) in [(u32::MAX - 1, 480), (640, u32::MAX - 1)] {
			let config = Config {
				codec: crate::Codec::H265,
				width,
				height,
				..crate::testing::encode_config(640, 480, 1_000_000, 30)
			};
			let refused = Stream::with_tools(Tools::FALLBACK, (64, 16), &config).err();
			assert!(
				matches!(refused, Some(Error::Limit(_))),
				"{width}x{height}: {refused:?}"
			);
		}
	}

	/// The coded size rounds up to whole minimum coding blocks, and the SPS crops it back.
	#[test]
	fn the_coded_size_is_whole_coding_blocks() {
		let config = Config {
			codec: crate::Codec::H265,
			..crate::testing::encode_config(852, 478, 1_000_000, 30)
		};
		let stream = Stream::with_tools(Tools::FALLBACK, (1, 1), &config).unwrap();
		assert_eq!(stream.coded(), (864, 480));
		let tools = Tools {
			log2_min_cb: 3,
			..Tools::FALLBACK
		};
		assert_eq!(Stream::with_tools(tools, (1, 1), &config).unwrap().coded(), (856, 480));
		// radeonsi's 64 by 16 surface alignment.
		assert_eq!(
			Stream::with_tools(tools, (64, 16), &config).unwrap().coded(),
			(896, 480)
		);
	}
}
