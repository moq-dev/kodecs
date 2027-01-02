//! H.264 picture identity, marking and output order come from kodecs-h264.

use super::*;
use crate::codec::std_video;
use dpb::Mark;
use kodecs_h264::{self as avc, Marking, Mmco, NaluType, PicOrderCnt, PictureId, Pps, SliceType, Sps, dpb};
use vk::native::*;

pub(super) struct Stream {
	parser: avc::Parser,
	tracker: avc::PocTracker,
	dpb: dpb::Dpb<Slot>,
	previous: u32,
	sets: Option<(Arc<Sps>, Arc<Pps>)>,
}

fn budget() -> usize {
	avc::Limits::new(avc::Profile::High, false, avc::Level::L6_2)
		.expect("High level 6.2")
		.max_nal_bytes
}

impl Stream {
	pub(super) fn new() -> Self {
		Self {
			parser: avc::Parser::new(budget()),
			tracker: Default::default(),
			dpb: dpb::Dpb::new(dpb::Late::Refuse),
			previous: 0,
			sets: None,
		}
	}

	pub(super) fn flush(&mut self) -> Vec<Slot> {
		let mut out = Vec::new();
		self.dpb.flush(&mut out);
		self.tracker.reset();
		self.sets = None;
		out
	}

	pub(super) fn decode(
		&mut self,
		device: &Arc<Inner>,
		session: &mut Session,
		mut data: &[u8],
		timestamp: u64,
	) -> Result<Vec<Slot>, Error> {
		annex_b(data, budget())?;
		let mut out = Vec::new();
		let mut slices = Slices::default();
		let mut first = None;
		let mut intra = true;
		let mut ended = false;
		while let Some((raw, charge)) = next_nal(&mut data, budget())? {
			let nalu = avc::Nalu::new(raw, budget()).map_err(invalid)?;
			let kind = nalu.header.type_;
			if matches!(kind, NaluType::SliceDpa | NaluType::SliceDpb | NaluType::SliceDpc) {
				return Err(unsupported("H.264 data partitioning"));
			}
			let unit = match self.parser.parse_unit(nalu, charge) {
				// An enhancement PPS may name a subset SPS. The parser evicts the
				// unresolved PPS, so a base-layer slice naming it still fails.
				Err(avc::Error::Missing) if kind == NaluType::Pps => continue,
				result => result.map_err(invalid)?,
			};
			let (nal, header, sps, pps, raw) = match unit {
				avc::Unit::Slice {
					nal,
					header,
					sps,
					pps,
					raw,
				} => (nal, header, sps, pps, raw),
				avc::Unit::Unsupported { .. } if matches!(kind, NaluType::SliceExt | NaluType::SliceDepth) => continue,
				avc::Unit::Unsupported { .. } => return Err(unsupported("unsupported H.264 slice")),
				avc::Unit::Other { nal, .. } => {
					ended |= matches!(nal.type_, NaluType::SeqEnd | NaluType::StreamEnd);
					continue;
				}
				_ if first.is_some() => return Err(invalid("H.264 parameter set after slice")),
				_ => continue,
			};
			if ended {
				return Err(invalid("H.264 slice after sequence end"));
			}
			if !matches!(header.slice_type, SliceType::I | SliceType::P | SliceType::B) || header.redundant_pic_cnt != 0
			{
				return Err(unsupported("H.264 switching or redundant slice"));
			}
			let identity = PictureId::new(nal, &header, &sps);
			if first.is_none() {
				sps.check_decoder_scope()
					.map_err(|e| unsupported(format!("H.264 sequence: {e}")))?;
				let limits = dpb::Limits::new(&sps).map_err(invalid)?;
				let idr = nal.type_ == NaluType::SliceIdr;
				if idr {
					if matches!(header.marking, Some(Marking::Idr(true, _))) {
						self.dpb.clear();
					} else {
						self.dpb.flush(&mut out);
					}
					self.tracker.reset();
				} else {
					if self.sets.as_ref().is_none_or(|(active, _)| *active != sps) {
						return Err(invalid("H.264 sequence must start with IDR"));
					}
					if header.frame_num != (self.previous + 1) % limits.max_frame_num() {
						return Err(unsupported("H.264 frame number gap"));
					}
				}
				self.dpb.configure(&limits);
				let (counts, update) = self.tracker.derive(nal, &header, &sps).map_err(invalid)?;
				let fields = [
					i32::try_from(counts.top_field_order_cnt).map_err(invalid)?,
					i32::try_from(counts.bottom_field_order_cnt).map_err(invalid)?,
				];
				first = Some((identity, nal, header.clone(), sps.clone(), pps.clone(), fields, update));
			}
			let (id, _, initial, _, _, fields, _) = first.as_ref().expect("first slice");
			if !id.same_picture(&identity) || initial.marking != header.marking {
				return Err(invalid("multiple H.264 pictures or inconsistent marking"));
			}
			let lists = self.dpb.lists(&header, fields[0].min(fields[1])).map_err(invalid)?;
			// Unused active entries can be padding (8.2.4). Each prediction
			// direction needs a real picture, and no frame may be inferred.
			let real = |list: &dpb::List<'_, Slot>| list.iter().flatten().any(|f| f.handle.is_some());
			if lists.iter().flatten().flatten().any(|f| f.handle.is_none())
				|| (header.slice_type != SliceType::I && !real(&lists[0]))
				|| (header.slice_type == SliceType::B && !real(&lists[1]))
			{
				return Err(invalid("missing H.264 reference"));
			}
			intra &= header.slice_type == SliceType::I;
			slices.push(
				header.first_mb_in_slice,
				sps.width_mbs * sps.height_mbs,
				raw,
				sps.limits.max_nal_bytes,
			)?;
		}
		if let Some((_, nal, header, sps, pps, fields, update)) = first {
			let format = format(&sps)?;
			let idr = nal.type_ == NaluType::SliceIdr;
			let active = session.obtain(device, format, idr)?;
			if self.sets.as_ref().is_none_or(|(s, p)| *s != sps || *p != pps) {
				parameters(active, format, &sps, &pps)?;
				self.sets = Some((sps.clone(), pps.clone()));
			}
			// List modifications are in the slices. Vulkan needs all marked pictures, including
			// those absent from the first slice's lists, before this picture's MMCOs.
			let mut refs = Vec::new();
			for r in self.dpb.frames().filter(|r| r.mark != Mark::Unused) {
				let slot = r.handle.ok_or_else(|| invalid("inferred H.264 reference"))?;
				refs.push((slot.layer, reference(r.frame_num, slot.fields, r.mark)?));
			}
			let layer = format.vacant(refs.iter().map(|r| r.0))?;
			let mut slots: Vec<_> = refs
				.iter()
				.map(|(id, info)| {
					(
						*id,
						vk::VideoDecodeH264DpbSlotInfoKHR::default().std_reference_info(info),
					)
				})
				.collect();
			let mut pic = std_video!(StdVideoDecodeH264PictureInfo {
				seq_parameter_set_id: sps.id,
				pic_parameter_set_id: pps.id,
				frame_num: header.frame_num as u16,
				idr_pic_id: u16::try_from(header.idr_pic_id.unwrap_or(0)).map_err(invalid)?,
				PicOrderCnt: fields,
			});
			pic.flags.set_is_intra(intra.into());
			pic.flags.set_IdrPicFlag(idr.into());
			pic.flags.set_is_reference((nal.ref_idc != 0).into());
			let mut info = vk::VideoDecodeH264PictureInfoKHR::default()
				.std_picture_info(&pic)
				.slice_offsets(&slices.offsets);
			let mut stored = dpb::Picture {
				frame_num: header.frame_num,
				poc: fields[0].min(fields[1]),
				mark: Mark::Unused,
			};
			let mut fields = fields;
			if nal.ref_idc != 0 {
				let marking = header.marking.as_ref().unwrap_or(&Marking::Sliding);
				stored.mark = self.dpb.mark(header.frame_num, marking).map_err(invalid)?;
				if matches!(marking, Marking::Adaptive(ops) if ops.contains(&Mmco::ForgetAll)) {
					self.dpb.flush(&mut out);
					for field in &mut fields {
						*field = field
							.checked_sub(stored.poc)
							.ok_or_else(|| invalid("MMCO5 field count overflow"))?;
					}
					stored.frame_num = 0;
					stored.poc = 0;
				}
				self.previous = stored.frame_num;
			}
			let current = reference(stored.frame_num, fields, stored.mark)?;
			let mut setup = vk::VideoDecodeH264DpbSlotInfoKHR::default().std_reference_info(&current);
			let frame = active.picture(&slices.bytes, timestamp, layer, &mut setup, &mut slots, &mut info)?;
			self.dpb
				.store(
					stored,
					Some(Slot {
						layer,
						frame,
						fields,
						min_temporal_id: 0,
					}),
					&mut out,
				)
				.map_err(invalid)?;
			self.tracker.commit(update);
		}
		if ended {
			out.extend(self.flush());
			*session = Session::default();
		}
		Ok(out)
	}
}

fn reference(number: u32, fields: [i32; 2], mark: Mark) -> Result<StdVideoDecodeH264ReferenceInfo, Error> {
	let index = if let Mark::Long(index) = mark { index } else { number };
	let mut info = std_video!(StdVideoDecodeH264ReferenceInfo {
		FrameNum: u16::try_from(index).map_err(invalid)?,
		PicOrderCnt: fields
	});
	info.flags
		.set_used_for_long_term_reference(matches!(mark, Mark::Long(_)).into());
	Ok(info)
}

fn format(sps: &Sps) -> Result<Format, Error> {
	let profile = u32::from(sps.profile.value());
	if !matches!(profile, 66 | 77 | 100) {
		return Err(unsupported("H.264 requires Baseline, Main or High"));
	}
	let level = sps.effective_level().map_err(invalid)?.value();
	// Standard Video counts levels from zero. Level 1b has no distinct value.
	let level = [
		10, 11, 12, 13, 20, 21, 22, 30, 31, 32, 40, 41, 42, 50, 51, 52, 60, 61, 62,
	]
	.iter()
	.position(|&id| id == level)
	.ok_or_else(|| unsupported("H.264 level has no Vulkan equivalent"))? as u32;
	Format {
		codec: Codec::H264,
		profile,
		level,
		coded: vk::Extent2D {
			width: 16 * sps.width_mbs,
			height: 16 * sps.height_mbs,
		},
		x: 0,
		y: 0,
		width: 0,
		height: 0,
		references: u32::from(sps.max_num_ref_frames).max(1),
	}
	.crop(sps.crop.map_or([0; 4], |c| [c.left, c.top, c.right, c.bottom]))
}

// The parser already resolved the default and fallback rules. Supply every
// list in scan order, including the two 8x8 lists when present in 4:2:0.
fn scaling(matrix: &avc::Matrix, transform_8x8: bool) -> StdVideoH264ScalingLists {
	let mut lists = std_video!(StdVideoH264ScalingLists {
		scaling_list_present_mask: if transform_8x8 { 0xff } else { 0x3f },
	});
	lists.ScalingList4x4.copy_from_slice(matrix.lists_4x4.as_chunks().0);
	if transform_8x8 {
		lists.ScalingList8x8[..2].copy_from_slice(matrix.lists_8x8.as_chunks().0);
	}
	lists
}

fn parameters(session: &mut gpu::Resources, format: Format, s: &Sps, p: &Pps) -> Result<(), Error> {
	let mut seq = std_video!(StdVideoH264SequenceParameterSet {
		profile_idc: format.profile,
		level_idc: format.level,
		chroma_format_idc: 1,
		seq_parameter_set_id: s.id,
		log2_max_frame_num_minus4: s.log2_max_frame_num - 4,
		max_num_ref_frames: s.max_num_ref_frames,
		pic_width_in_mbs_minus1: s.width_mbs - 1,
		pic_height_in_map_units_minus1: s.height_mbs - 1,
	});
	match &s.pic_order_cnt {
		PicOrderCnt::Lsb { log2_max_lsb } => seq.log2_max_pic_order_cnt_lsb_minus4 = log2_max_lsb - 4,
		PicOrderCnt::Cycle {
			delta_always_zero,
			offset_for_non_ref_pic,
			offset_for_top_to_bottom_field,
			offset_for_ref_frame,
		} => {
			seq.pic_order_cnt_type = 1;
			seq.flags
				.set_delta_pic_order_always_zero_flag((*delta_always_zero).into());
			seq.offset_for_non_ref_pic = *offset_for_non_ref_pic;
			seq.offset_for_top_to_bottom_field = *offset_for_top_to_bottom_field;
			seq.num_ref_frames_in_pic_order_cnt_cycle = offset_for_ref_frame.len() as u8;
			if !offset_for_ref_frame.is_empty() {
				seq.pOffsetForRefFrame = offset_for_ref_frame.as_ptr();
			}
		}
		PicOrderCnt::Decode => seq.pic_order_cnt_type = 2,
	}
	if let Some(c) = s.crop {
		seq.flags.set_frame_cropping_flag(1);
		seq.frame_crop_left_offset = c.left / 2;
		seq.frame_crop_top_offset = c.top / 2;
		seq.frame_crop_right_offset = c.right / 2;
		seq.frame_crop_bottom_offset = c.bottom / 2;
	}
	let f = &mut seq.flags;
	f.set_frame_mbs_only_flag(1);
	f.set_constraint_set0_flag((s.constraint_flags >> 7).into());
	f.set_constraint_set1_flag(((s.constraint_flags >> 6) & 1).into());
	f.set_constraint_set2_flag(((s.constraint_flags >> 5) & 1).into());
	f.set_constraint_set3_flag(((s.constraint_flags >> 4) & 1).into());
	f.set_constraint_set4_flag(((s.constraint_flags >> 3) & 1).into());
	f.set_constraint_set5_flag(((s.constraint_flags >> 2) & 1).into());
	f.set_gaps_in_frame_num_value_allowed_flag(s.gaps_in_frame_num_allowed.into());
	f.set_direct_8x8_inference_flag(s.direct_8x8_inference.into());
	let mut pic = std_video!(StdVideoH264PictureParameterSet {
		seq_parameter_set_id: p.sps_id,
		pic_parameter_set_id: p.id,
		num_ref_idx_l0_default_active_minus1: p.num_ref_idx_l0_default_active - 1,
		num_ref_idx_l1_default_active_minus1: p.num_ref_idx_l1_default_active - 1,
		weighted_bipred_idc: p.weighted_bipred_idc.into(),
		pic_init_qp_minus26: (p.pic_init_qp - 26) as i8,
		pic_init_qs_minus26: (p.pic_init_qs - 26) as i8,
		chroma_qp_index_offset: p.chroma_qp_index_offset as i8,
		second_chroma_qp_index_offset: p.second_chroma_qp_index_offset as i8,
	});
	let f = &mut pic.flags;
	f.set_entropy_coding_mode_flag(p.entropy_coding_mode.into());
	f.set_deblocking_filter_control_present_flag(p.deblocking_filter_control_present.into());
	f.set_weighted_pred_flag(p.weighted_pred.into());
	f.set_transform_8x8_mode_flag(p.transform_8x8_mode.into());
	f.set_constrained_intra_pred_flag(p.constrained_intra_pred.into());
	f.set_bottom_field_pic_order_in_frame_present_flag(p.bottom_field_pic_order_in_frame_present.into());
	f.set_redundant_pic_cnt_present_flag(p.redundant_pic_cnt_present.into());
	let sequence_lists = s.scaling.as_ref().map(|m| scaling(m, true));
	if let Some(lists) = &sequence_lists {
		seq.flags.set_seq_scaling_matrix_present_flag(1);
		seq.pScalingLists = lists;
	}
	let picture_lists = p.scaling.as_ref().map(|m| scaling(m, p.transform_8x8_mode));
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
