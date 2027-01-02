//! H.265 reference set indices are codec DPB slots. Translate them to image layers
//! through each entry's handle, including after bumping or an IRAP cut.

use super::*;
use crate::codec::std_video;
use kodecs_h265::{self as hevc, Pps, SliceHeader, Sps, Vps, dpb};
use vk::native::*;

// H.265 A.8, in Standard Video order: level_idc, MaxLumaPs, Main and High tier MaxCPB.
// CpbNalFactor is 1100 bits for Main (A.4.2). A whole access unit must fit in the CPB.
const LEVELS: [(u8, u32, usize, usize); 13] = [
	(30, 36_864, 350, 0),
	(60, 122_880, 1_500, 0),
	(63, 245_760, 3_000, 0),
	(90, 552_960, 6_000, 0),
	(93, 983_040, 10_000, 0),
	(120, 2_228_224, 12_000, 30_000),
	(123, 2_228_224, 20_000, 50_000),
	(150, 8_912_896, 25_000, 100_000),
	(153, 8_912_896, 40_000, 160_000),
	(156, 8_912_896, 60_000, 240_000),
	(180, 35_651_584, 60_000, 240_000),
	(183, 35_651_584, 120_000, 480_000),
	(186, 35_651_584, 240_000, 800_000),
];
const BUDGET: usize = 800_000 * 1_100 / 8;

type Sets = (Arc<Vps>, Arc<Sps>, Arc<Pps>);

pub(super) struct Stream {
	parser: hevc::Parser,
	tracker: hevc::PocTracker,
	dpb: dpb::Dpb<Slot>,
	sets: Option<Sets>,
}

impl Stream {
	pub(super) fn new() -> Self {
		Self {
			parser: hevc::Parser::new(BUDGET),
			tracker: Default::default(),
			dpb: dpb::Dpb::new(),
			sets: None,
		}
	}

	pub(super) fn flush(&mut self) -> Vec<Slot> {
		self.tracker.end_of_sequence();
		self.sets = None;
		self.dpb.drain().into_iter().map(|e| e.handle).collect()
	}

	pub(super) fn decode(
		&mut self,
		device: &Arc<Inner>,
		session: &mut Session,
		mut data: &[u8],
		timestamp: u64,
	) -> Result<Vec<Slot>, Error> {
		annex_b(data, BUDGET)?;
		let mut out = Vec::new();
		let mut slices = Slices::default();
		let mut first = None;
		let mut ended = false;
		let mut skipped = false;
		while let Some((raw, charge)) = next_nal(&mut data, BUDGET)? {
			let nalu = hevc::Nalu::new(raw, BUDGET).map_err(invalid)?;
			if nalu.layer() != 0 {
				continue;
			}
			let unit = self.parser.parse_unit(nalu, charge).map_err(invalid)?;
			let (nalu, header, sps, pps) = match unit {
				hevc::Unit::Slice { nalu, header, sps, pps } => (nalu, header, sps, pps),
				hevc::Unit::Unsupported { .. } => return Err(unsupported("reserved H.265 slice type")),
				hevc::Unit::EndOfSequence { .. } | hevc::Unit::EndOfBitstream { .. } => {
					ended = true;
					continue;
				}
				hevc::Unit::Other { .. } => continue,
				_ if first.is_some() => return Err(invalid("H.265 parameter set after slice")),
				_ => continue,
			};
			if ended || nalu.temporal_id() > sps.max_sub_layers_minus1 {
				return Err(invalid("H.265 slice after end or outside temporal layers"));
			}
			if self.dpb.should_skip_rasl(nalu.kind()) && first.is_none() {
				skipped = true;
				continue;
			}
			if skipped {
				return Err(invalid("mixed skipped and decoded pictures"));
			}
			if first.is_none() {
				if !header.first_slice_segment_in_pic_flag {
					return Err(invalid("missing first H.265 slice"));
				}
				let (format, budget) = format(&sps, &pps)?;
				let vps = self
					.parser
					.vps(sps.video_parameter_set_id)
					.ok_or_else(|| invalid("missing H.265 VPS"))?;
				let (poc, update) = self
					.tracker
					.derive(&nalu, &header, sps.log2_max_pic_order_cnt_lsb_minus4)
					.map_err(invalid)?;
				let restart = nalu.is_irap() && poc.no_rasl_output_flag;
				if !restart && self.sets.as_ref().is_none_or(|(v, s, _)| *s != sps || *v != vps) {
					return Err(invalid("H.265 sequence must start with a random access picture"));
				}
				let buffering = usize::from(sps.max_dec_pic_buffering_minus1[sps.max_sub_layers_minus1 as usize]) + 1;
				self.dpb.configure(buffering, &sps).map_err(invalid)?;
				let pic = dpb::Picture {
					nalu_type: nalu.kind(),
					no_rasl_output_flag: poc.no_rasl_output_flag,
					pic_order_cnt_val: i32::try_from(poc.pic_order_cnt).map_err(invalid)?,
					no_output_of_prior_pics_flag: poc.no_output_of_prior_pics_flag,
					pic_output_flag: header.pic_output_flag,
					short_term_ref_pic_set_size_bits: header.st_rps_bits,
				};
				let (rps, bumped) = self.dpb.prepare_picture(pic, poc, &header, &sps).map_err(invalid)?;
				out.extend(bumped.into_iter().map(|it| it.handle));
				first = Some((
					nalu,
					header.clone(),
					(vps, sps.clone(), pps),
					format,
					budget,
					pic,
					rps,
					update,
					restart,
				));
			}
			let (nal, initial, _, _, budget, _, rps, _, _) = first.as_ref().expect("first slice");
			if nalu.kind() != nal.kind() || nalu.temporal_id() != nal.temporal_id() || !same_picture(initial, &header) {
				return Err(invalid("inconsistent H.265 picture"));
			}
			if !header.dependent_slice_segment_flag {
				let lists = self.dpb.lists(rps, &header).map_err(invalid)?;
				if lists.iter().flatten().any(Option::is_none) {
					return Err(invalid("missing H.265 reference"));
				}
			}
			slices.push(header.segment_address, sps.pic_size_in_ctbs_y, nalu.data(), *budget)?;
		}
		if let Some((nalu, header, sets, format, _, pic, rps, update, restart)) = first {
			let active = session.obtain(device, format, restart)?;
			if self.sets.as_ref() != Some(&sets) {
				parameters(active, format, &sets)?;
				self.sets = Some(sets.clone());
			}
			let refs = self.dpb.references();
			let layers: Vec<_> = refs.iter().map(|r| r.handle.layer).collect();
			let layer = format.vacant(layers.iter().copied())?;
			let list = |set: &[Option<u8>]| -> Result<[u8; 8], Error> {
				let mut ids = [0xff; 8];
				if set.len() > ids.len() {
					return Err(unsupported("H.265 reference set exceeds eight entries"));
				}
				for (id, &slot) in ids.iter_mut().zip(set) {
					let index = refs
						.iter()
						.position(|r| Some(r.slot) == slot)
						.ok_or_else(|| invalid("missing H.265 RPS entry"))?;
					if refs[index].handle.min_temporal_id > nalu.temporal_id() {
						return Err(invalid("H.265 reference unavailable to this temporal layer"));
					}
					*id = layers[index];
				}
				Ok(ids)
			};
			let (_, sps, pps) = &sets;
			let r = header.short_term_ref_pic_set;
			let deltas = if r.inter_ref_pic_set_prediction_flag && !header.short_term_ref_pic_set_sps_flag {
				let index = sps
					.short_term_ref_pic_set
					.len()
					.checked_sub(usize::from(r.delta_idx_minus1) + 1)
					.ok_or_else(|| invalid("H.265 reference RPS index"))?;
				sps.short_term_ref_pic_set[index].num_delta_pocs as u8
			} else {
				0
			};
			let mut info = std_video!(StdVideoDecodeH265PictureInfo {
				sps_video_parameter_set_id: sps.video_parameter_set_id,
				pps_seq_parameter_set_id: pps.seq_parameter_set_id,
				pps_pic_parameter_set_id: pps.pic_parameter_set_id,
				PicOrderCntVal: pic.pic_order_cnt_val,
				NumDeltaPocsOfRefRpsIdx: deltas,
				NumBitsForSTRefPicSetInSlice: u16::try_from(header.st_rps_bits).map_err(invalid)?,
				RefPicSetStCurrBefore: list(&rps.st_curr_before)?,
				RefPicSetStCurrAfter: list(&rps.st_curr_after)?,
				RefPicSetLtCurr: list(&rps.lt_curr)?,
			});
			info.flags.set_IrapPicFlag(nalu.is_irap().into());
			info.flags.set_IdrPicFlag(nalu.is_idr().into());
			// H.265 7.4.2.2: *_N excludes prediction in this sub-layer but
			// higher sub-layers may still use it. Retire layers only via the RPS.
			let sub_layer_non_ref = !nalu.is_irap() && nalu.kind() & 1 == 0;
			info.flags.set_IsReference(1);
			info.flags
				.set_short_term_ref_pic_set_sps_flag(header.short_term_ref_pic_set_sps_flag.into());
			let mut codec = vk::VideoDecodeH265PictureInfoKHR::default()
				.std_picture_info(&info)
				.slice_segment_offsets(&slices.offsets);
			let std: Vec<_> = refs
				.iter()
				.map(|entry| {
					let mut std = std_video!(StdVideoDecodeH265ReferenceInfo {
						PicOrderCntVal: entry.poc
					});
					std.flags
						.set_used_for_long_term_reference((entry.reference == dpb::Reference::LongTerm).into());
					std
				})
				.collect();
			let mut slots: Vec<_> = layers
				.iter()
				.zip(&std)
				.map(|(r, info)| {
					(
						*r,
						vk::VideoDecodeH265DpbSlotInfoKHR::default().std_reference_info(info),
					)
				})
				.collect();
			let current = std_video!(StdVideoDecodeH265ReferenceInfo {
				PicOrderCntVal: pic.pic_order_cnt_val
			});
			let mut setup = vk::VideoDecodeH265DpbSlotInfoKHR::default().std_reference_info(&current);
			let frame = active.picture(&slices.bytes, timestamp, layer, &mut setup, &mut slots, &mut codec)?;
			let bumped = self
				.dpb
				.store_picture(
					pic,
					Slot {
						layer,
						frame,
						fields: [0; 2],
						min_temporal_id: nalu.temporal_id() + u8::from(sub_layer_non_ref),
					},
				)
				.map_err(invalid)?;
			out.extend(bumped.into_iter().map(|it| it.handle));
			self.tracker.commit(update);
		}
		if ended {
			out.extend(self.flush());
			*session = Session::default();
		}
		Ok(out)
	}
}

fn same_picture(a: &SliceHeader, b: &SliceHeader) -> bool {
	a.pic_parameter_set_id == b.pic_parameter_set_id
		&& a.no_output_of_prior_pics_flag == b.no_output_of_prior_pics_flag
		&& (b.dependent_slice_segment_flag
			|| (a.pic_output_flag == b.pic_output_flag
				&& a.pic_order_cnt_lsb == b.pic_order_cnt_lsb
				&& a.short_term_ref_pic_set_sps_flag == b.short_term_ref_pic_set_sps_flag
				&& a.short_term_ref_pic_set_idx == b.short_term_ref_pic_set_idx
				&& a.short_term_ref_pic_set == b.short_term_ref_pic_set
				&& a.st_rps_bits == b.st_rps_bits
				&& a.num_long_term_sps == b.num_long_term_sps
				&& a.num_long_term_pics == b.num_long_term_pics
				&& a.lt_idx_sps == b.lt_idx_sps
				&& a.poc_lsb_lt == b.poc_lsb_lt
				&& a.used_by_curr_pic_lt == b.used_by_curr_pic_lt
				&& a.delta_poc_msb_present_flag == b.delta_poc_msb_present_flag
				&& a.delta_poc_msb_cycle_lt == b.delta_poc_msb_cycle_lt))
}

fn format(s: &Sps, p: &Pps) -> Result<(Format, usize), Error> {
	let ptl = &s.profile_tier_level;
	let g = &ptl.general;
	if g.profile_space != 0
		|| (g.profile_idc != 1 && !g.profile_compatibility_flag[1])
		|| (g.interlaced_source_flag && !g.progressive_source_flag)
		|| s.chroma_format_idc != 1
		|| s.bit_depth_luma_minus8 != 0
		|| s.bit_depth_chroma_minus8 != 0
		|| s.vui.as_ref().is_some_and(|v| v.field_seq_flag)
		|| s.extension_present_flag
		|| p.extension_present_flag
	{
		return Err(unsupported(
			"H.265 requires progressive 8-bit 4:2:0 Main without extensions",
		));
	}
	if s.ctb_log2_size_y < 4 || (p.tiles.is_some() && p.entropy_coding_sync_enabled_flag) {
		return Err(unsupported("H.265 Main CTB size or simultaneous tiles and wavefronts"));
	}
	let (level, &(_, samples, main, high)) = LEVELS
		.iter()
		.enumerate()
		.find(|(_, l)| l.0 == ptl.general_level_idc)
		.ok_or_else(|| unsupported("unknown H.265 level"))?;
	let budget = (if g.tier_flag { high } else { main }) * 1100 / 8;
	let references = s.max_dec_pic_buffering_minus1[s.max_sub_layers_minus1 as usize];
	let width = u32::from(s.pic_width_in_luma_samples);
	let height = u32::from(s.pic_height_in_luma_samples);
	// Main profile, Tables A.8 and A.9. The syntax parser also supports
	// profiles outside the decoder's scope.
	let (columns, rows) = match ptl.general_level_idc {
		..=63 => (1, 1),
		90 => (2, 2),
		93 => (3, 3),
		120 | 123 => (5, 5),
		150..=156 => (10, 11),
		_ => (20, 22),
	};
	if budget == 0
		|| (ptl.general_level_idc >= 150 && s.ctb_log2_size_y < 5)
		|| p.tiles
			.is_some_and(|t| t.columns_minus1 >= columns || t.rows_minus1 >= rows)
		|| s.pic_size_in_samples_y > samples
		|| width.max(height).pow(2) > 8 * samples
		|| usize::from(references) >= s.max_dpb_size()
	{
		return Err(invalid("H.265 level limits exceeded"));
	}
	let format = Format {
		codec: Codec::H265,
		profile: crate::codec::H265_PROFILE,
		level: level as u32,
		coded: vk::Extent2D { width, height },
		x: 0,
		y: 0,
		width,
		height,
		references: u32::from(references).max(1),
	};
	let crop = s
		.conformance_window
		.map_or([0; 4], |c| [c.left, c.top, c.right, c.bottom]);
	Ok((format.crop(crop.map(|v| v.saturating_mul(2)))?, budget))
}

fn parameters(session: &mut gpu::Resources, format: Format, (v, s, p): &Sets) -> Result<(), Error> {
	if v.max_sub_layers_minus1 < s.max_sub_layers_minus1 {
		return Err(unsupported("H.265 VPS layer configuration"));
	}
	let g = &s.profile_tier_level.general;
	let mut profile = std_video!(StdVideoH265ProfileTierLevel {
		general_profile_idc: format.profile,
		general_level_idc: format.level
	});
	profile.flags.set_general_tier_flag(g.tier_flag.into());
	profile
		.flags
		.set_general_progressive_source_flag(g.progressive_source_flag.into());
	profile
		.flags
		.set_general_interlaced_source_flag(g.interlaced_source_flag.into());
	profile
		.flags
		.set_general_non_packed_constraint_flag(g.non_packed_constraint_flag.into());
	profile
		.flags
		.set_general_frame_only_constraint_flag(g.frame_only_constraint_flag.into());
	let vb = StdVideoH265DecPicBufMgr {
		max_latency_increase_plus1: v.max_latency_increase_plus1,
		max_dec_pic_buffering_minus1: v.max_dec_pic_buffering_minus1,
		max_num_reorder_pics: v.max_num_reorder_pics,
	};
	let mut video = std_video!(StdVideoH265VideoParameterSet {
		vps_video_parameter_set_id: v.video_parameter_set_id,
		vps_max_sub_layers_minus1: v.max_sub_layers_minus1,
		pDecPicBufMgr: &vb,
		pProfileTierLevel: &profile
	});
	video
		.flags
		.set_vps_temporal_id_nesting_flag(v.temporal_id_nesting_flag.into());
	video
		.flags
		.set_vps_sub_layer_ordering_info_present_flag(v.sub_layer_ordering_info_present_flag.into());
	let sb = StdVideoH265DecPicBufMgr {
		max_latency_increase_plus1: s.max_latency_increase_plus1,
		max_dec_pic_buffering_minus1: s.max_dec_pic_buffering_minus1,
		max_num_reorder_pics: s.max_num_reorder_pics,
	};
	let sets: Vec<_> = s
		.short_term_ref_pic_set
		.iter()
		.map(short_term)
		.collect::<Result<_, _>>()?;
	let mut seq = std_video!(StdVideoH265SequenceParameterSet {
		chroma_format_idc: 1,
		pic_width_in_luma_samples: format.coded.width,
		pic_height_in_luma_samples: format.coded.height,
		sps_video_parameter_set_id: s.video_parameter_set_id,
		sps_max_sub_layers_minus1: s.max_sub_layers_minus1,
		sps_seq_parameter_set_id: s.seq_parameter_set_id,
		log2_max_pic_order_cnt_lsb_minus4: s.log2_max_pic_order_cnt_lsb_minus4,
		log2_min_luma_coding_block_size_minus3: s.log2_min_luma_coding_block_size_minus3,
		log2_diff_max_min_luma_coding_block_size: s.log2_diff_max_min_luma_coding_block_size,
		log2_min_luma_transform_block_size_minus2: s.log2_min_luma_transform_block_size_minus2,
		log2_diff_max_min_luma_transform_block_size: s.log2_diff_max_min_luma_transform_block_size,
		max_transform_hierarchy_depth_inter: s.max_transform_hierarchy_depth_inter,
		max_transform_hierarchy_depth_intra: s.max_transform_hierarchy_depth_intra,
		pProfileTierLevel: &profile,
		pDecPicBufMgr: &sb,
		num_short_term_ref_pic_sets: sets.len() as u8,
	});
	if !sets.is_empty() {
		seq.pShortTermRefPicSet = sets.as_ptr();
	}
	let mut long = std_video!(StdVideoH265LongTermRefPicsSps {});
	if let Some(r) = s.long_term_ref_pics {
		seq.flags.set_long_term_ref_pics_present_flag(1);
		seq.num_long_term_ref_pics_sps = r.count;
		long.lt_ref_pic_poc_lsb_sps = r.poc_lsb;
		for (i, used) in r.used_by_curr_pic.iter().enumerate() {
			long.used_by_curr_pic_lt_sps_flag |= u32::from(*used) << i;
		}
		seq.pLongTermRefPicsSps = &long;
	}
	if let Some(c) = s.conformance_window {
		seq.flags.set_conformance_window_flag(1);
		seq.conf_win_left_offset = c.left;
		seq.conf_win_top_offset = c.top;
		seq.conf_win_right_offset = c.right;
		seq.conf_win_bottom_offset = c.bottom;
	}
	if let Some(pcm) = s.pcm {
		seq.flags.set_pcm_enabled_flag(1);
		seq.flags
			.set_pcm_loop_filter_disabled_flag(pcm.loop_filter_disabled_flag.into());
		seq.pcm_sample_bit_depth_luma_minus1 = pcm.sample_bit_depth_luma_minus1;
		seq.pcm_sample_bit_depth_chroma_minus1 = pcm.sample_bit_depth_chroma_minus1;
		seq.log2_min_pcm_luma_coding_block_size_minus3 = pcm.log2_min_luma_coding_block_size_minus3;
		seq.log2_diff_max_min_pcm_luma_coding_block_size = pcm.log2_diff_max_min_luma_coding_block_size;
	}
	let f = &mut seq.flags;
	f.set_sps_temporal_id_nesting_flag(s.temporal_id_nesting_flag.into());
	f.set_sps_sub_layer_ordering_info_present_flag(s.sub_layer_ordering_info_present_flag.into());
	f.set_amp_enabled_flag(s.amp_enabled_flag.into());
	f.set_sample_adaptive_offset_enabled_flag(s.sample_adaptive_offset_enabled_flag.into());
	f.set_sps_temporal_mvp_enabled_flag(s.temporal_mvp_enabled_flag.into());
	f.set_strong_intra_smoothing_enabled_flag(s.strong_intra_smoothing_enabled_flag.into());
	let mut pic = picture_set(p, v.video_parameter_set_id)?;
	seq.flags.set_scaling_list_enabled_flag(s.scaling_list_enabled.into());
	let sequence_lists = s.scaling_list.as_ref().map(scaling);
	if let Some(lists) = &sequence_lists {
		seq.flags.set_sps_scaling_list_data_present_flag(1);
		seq.pScalingLists = lists;
	}
	let picture_lists = p.scaling_list.as_ref().map(scaling);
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

// H.265 7.3.4 codes only matrices 0 and 3 at 32x32. Standard Video uses
// their actual DC coefficients, while the syntax stores the difference from 8.
fn scaling(m: &hevc::ScalingLists) -> StdVideoH265ScalingLists {
	StdVideoH265ScalingLists {
		ScalingList4x4: m.scaling_list_4x4,
		ScalingList8x8: m.scaling_list_8x8,
		ScalingList16x16: m.scaling_list_16x16,
		ScalingList32x32: [0, 3].map(|i| m.scaling_list_32x32[i]),
		ScalingListDCCoef16x16: m.scaling_list_dc_coef_minus8_16x16.map(|v| (v + 8) as u8),
		ScalingListDCCoef32x32: [0, 3].map(|i| (m.scaling_list_dc_coef_minus8_32x32[i] + 8) as u8),
	}
}

/// Encode the parser's derived deltas explicitly, even for a predicted SPS set.
fn short_term(r: &hevc::ShortTermRefPicSet) -> Result<StdVideoH265ShortTermRefPicSet, Error> {
	let mut set = std_video!(StdVideoH265ShortTermRefPicSet {
		num_negative_pics: r.num_negative_pics,
		num_positive_pics: r.num_positive_pics
	});
	let mut prev = 0;
	for i in 0..usize::from(r.num_negative_pics) {
		set.delta_poc_s0_minus1[i] = u16::try_from(prev - r.delta_poc_s0[i] - 1).map_err(invalid)?;
		set.used_by_curr_pic_s0_flag |= u16::from(r.used_by_curr_pic_s0[i]) << i;
		prev = r.delta_poc_s0[i];
	}
	prev = 0;
	for i in 0..usize::from(r.num_positive_pics) {
		set.delta_poc_s1_minus1[i] = u16::try_from(r.delta_poc_s1[i] - prev - 1).map_err(invalid)?;
		set.used_by_curr_pic_s1_flag |= u16::from(r.used_by_curr_pic_s1[i]) << i;
		prev = r.delta_poc_s1[i];
	}
	Ok(set)
}

fn picture_set(p: &Pps, vps: u8) -> Result<StdVideoH265PictureParameterSet, Error> {
	let mut pic = std_video!(StdVideoH265PictureParameterSet {
		pps_pic_parameter_set_id: p.pic_parameter_set_id,
		pps_seq_parameter_set_id: p.seq_parameter_set_id,
		sps_video_parameter_set_id: vps,
		num_extra_slice_header_bits: p.num_extra_slice_header_bits,
		num_ref_idx_l0_default_active_minus1: p.num_ref_idx_l0_default_active_minus1,
		num_ref_idx_l1_default_active_minus1: p.num_ref_idx_l1_default_active_minus1,
		init_qp_minus26: p.init_qp_minus26,
		diff_cu_qp_delta_depth: p.diff_cu_qp_delta_depth.unwrap_or(0),
		pps_cb_qp_offset: p.cb_qp_offset,
		pps_cr_qp_offset: p.cr_qp_offset,
		log2_parallel_merge_level_minus2: p.log2_parallel_merge_level_minus2,
	});
	let f = &mut pic.flags;
	f.set_dependent_slice_segments_enabled_flag(p.dependent_slice_segments_enabled_flag.into());
	f.set_output_flag_present_flag(p.output_flag_present_flag.into());
	f.set_sign_data_hiding_enabled_flag(p.sign_data_hiding_enabled_flag.into());
	f.set_cabac_init_present_flag(p.cabac_init_present_flag.into());
	f.set_constrained_intra_pred_flag(p.constrained_intra_pred_flag.into());
	f.set_transform_skip_enabled_flag(p.transform_skip_enabled_flag.into());
	f.set_cu_qp_delta_enabled_flag(p.diff_cu_qp_delta_depth.is_some().into());
	f.set_pps_slice_chroma_qp_offsets_present_flag(p.slice_chroma_qp_offsets_present_flag.into());
	f.set_weighted_pred_flag(p.weighted_pred_flag.into());
	f.set_weighted_bipred_flag(p.weighted_bipred_flag.into());
	f.set_transquant_bypass_enabled_flag(p.transquant_bypass_enabled_flag.into());
	f.set_entropy_coding_sync_enabled_flag(p.entropy_coding_sync_enabled_flag.into());
	f.set_pps_loop_filter_across_slices_enabled_flag(p.loop_filter_across_slices_enabled_flag.into());
	f.set_lists_modification_present_flag(p.lists_modification_present_flag.into());
	f.set_slice_segment_header_extension_present_flag(p.slice_segment_header_extension_present_flag.into());
	if let Some(d) = p.deblocking_filter {
		f.set_deblocking_filter_control_present_flag(1);
		f.set_deblocking_filter_override_enabled_flag(d.override_enabled_flag.into());
		f.set_pps_deblocking_filter_disabled_flag(d.disabled_flag.into());
		pic.pps_beta_offset_div2 = d.beta_offset_div2;
		pic.pps_tc_offset_div2 = d.tc_offset_div2;
	}
	if let Some(t) = p.tiles {
		f.set_tiles_enabled_flag(1);
		f.set_uniform_spacing_flag(t.uniform_spacing_flag.into());
		f.set_loop_filter_across_tiles_enabled_flag(t.loop_filter_across_tiles_enabled_flag.into());
		pic.num_tile_columns_minus1 = t.columns_minus1;
		pic.num_tile_rows_minus1 = t.rows_minus1;
		for (dst, src) in pic.column_width_minus1.iter_mut().zip(t.column_width_minus1) {
			*dst = u16::try_from(src).map_err(invalid)?;
		}
		for (dst, src) in pic.row_height_minus1.iter_mut().zip(t.row_height_minus1) {
			*dst = u16::try_from(src).map_err(invalid)?;
		}
	}
	Ok(pic)
}
