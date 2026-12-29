//! AV1 Main profile, with one tile, a low-delay LAST_FRAME reference and no reordering.
//! The packed OBUs and VA parameters describe the same picture, including the
//! positions at which the rate controller patches its quantizer and filters.

use super::{bits::Rbsp, packed_header, Config, Error, PictureInfo};

use crate::{
	bindings as va, Display, Picture, VAConfigAttrib, VAConfigAttribType as Attr, VAEncPackedHeaderType, VAEntrypoint,
	VAProfile, VA_ATTRIB_NOT_SUPPORTED, VA_ENC_PACKED_HEADER_PICTURE, VA_ENC_PACKED_HEADER_RAW_DATA,
	VA_ENC_PACKED_HEADER_SEQUENCE, VA_INVALID_ID,
};

pub(super) const PACKED: u32 =
	VA_ENC_PACKED_HEADER_RAW_DATA | VA_ENC_PACKED_HEADER_SEQUENCE | VA_ENC_PACKED_HEADER_PICTURE;
const SB: u32 = 64;
// AV1 tile_info() limits width and area independently in whole superblocks.
pub(super) const MAX_TILE_WIDTH: u32 = 4096;
pub(super) const MAX_TILE_AREA: u64 = 4096 * 2304;
const DELIMITER: [u8; 2] = [0x12, 0];

pub(super) struct Tools {
	size_bytes: u32,
	tx_mode: u32,
}

impl Tools {
	pub(super) fn query(display: &Display, entrypoint: VAEntrypoint::Type) -> Result<Self, Error> {
		let mut attrs = [
			Attr::VAConfigAttribEncAV1,
			Attr::VAConfigAttribEncAV1Ext1,
			Attr::VAConfigAttribEncAV1Ext2,
			Attr::VAConfigAttribEncPackedHeaders,
			Attr::VAConfigAttribEncMaxRefFrames,
		]
		.map(|type_| VAConfigAttrib { type_, value: 0 });
		display.get_config_attributes(VAProfile::VAProfileAV1Profile0, entrypoint, &mut attrs)?;
		Self::from_attrs(attrs.map(|attr| attr.value))
	}

	fn from_attrs(attrs: [u32; 5]) -> Result<Self, Error> {
		if attrs.contains(&VA_ATTRIB_NOT_SUPPORTED) {
			return Err(Error::Unsupported("missing AV1 encode capabilities".into()));
		}
		let [features, filters, limits, packed, refs] = attrs;
		if packed & PACKED != PACKED {
			return Err(Error::Unsupported(
				"AV1 needs packed sequence, picture and raw headers".into(),
			));
		}
		if refs & 0xffff == 0 {
			return Err(Error::Unsupported("AV1 needs one forward reference".into()));
		}
		// SAFETY: each union overlays the VA attribute's u32 with integer bitfields.
		let (features, filters, limits) = unsafe {
			(
				va::VAConfigAttribValEncAV1 { value: features }.bits,
				va::VAConfigAttribValEncAV1Ext1 { value: filters }.bits,
				va::VAConfigAttribValEncAV1Ext2 { value: limits }.bits,
			)
		};
		// VA_FEATURE_REQUIRED on any tool this stream leaves off.
		if [
			features.support_128x128_superblock(),
			features.support_filter_intra(),
			features.support_intra_edge_filter(),
			features.support_interintra_compound(),
			features.support_masked_compound(),
			features.support_warped_motion(),
			features.support_palette_mode(),
			features.support_dual_filter(),
			features.support_jnt_comp(),
			features.support_ref_frame_mvs(),
			features.support_superres(),
			features.support_restoration(),
			features.support_allow_intrabc(),
		]
		.contains(&2)
		{
			return Err(Error::Unsupported(
				"driver requires an AV1 coding tool this encoder leaves off".into(),
			));
		}
		if filters.interpolation_filter() & 1 == 0 {
			return Err(Error::Unsupported("AV1 needs eight-tap interpolation".into()));
		}
		// A single tile fits even when max_tile_num_minus1 is zero. There is
		// no tile_size_bytes_minus1 in a single-tile header.
		let tx_mode = match limits.tx_mode_support() {
			mask if mask & 4 != 0 => 2,
			mask if mask & 2 != 0 => 1,
			_ => return Err(Error::Unsupported("no supported AV1 transform mode".into())),
		};
		Ok(Self {
			size_bytes: limits.obu_size_bytes_minus1() + 1,
			tx_mode,
		})
	}
}

pub(super) fn round((w, h): (u32, u32)) -> (u32, u32) {
	(w.max(SB), h.max(SB))
}

#[derive(Clone, Copy)]
struct Level {
	index: u8,
	high: bool,
}

/// AV1 Annex A.3. Every picture is shown once, so the stricter display
/// rate also bounds the decode rate. Prefer Main tier for interoperability.
fn level(width: u32, height: u32, fps: u32, bitrate: u32) -> Option<Level> {
	// One uniform tile must fit in whole 64×64 superblocks. The largest
	// defined level permits 8704 visible rows.
	if !(16..=MAX_TILE_WIDTH).contains(&width)
		|| !(16..=8704).contains(&height)
		|| u64::from(width.next_multiple_of(SB)) * u64::from(height.next_multiple_of(SB)) > MAX_TILE_AREA
	{
		return None;
	}
	// Annex A.3 counts tile throughput in 8-pixel units (pairs of
	// mode-info blocks), excluding superblock padding.
	let fps = u64::from(fps.max(1));
	let tile = u64::from(width.next_multiple_of(8)) * u64::from(height.next_multiple_of(8));
	if tile * fps > 588_251_136 {
		return None;
	}
	let area = u64::from(width) * u64::from(height);
	// Index, MaxPicSize, MaxHSize, MaxVSize, MaxDisplayRate, Main and High kbps.
	// Levels 5.3 and 6.3 increase only MaxDecodeRate over 5.2 and 6.2.
	let levels = [
		(0, 147_456, 2048, 1152, 4_423_680, 1_500, 0),
		(1, 278_784, 2816, 1584, 8_363_520, 3_000, 0),
		(4, 665_856, 4352, 2448, 19_975_680, 6_000, 0),
		(5, 1_065_024, 5504, 3096, 31_950_720, 10_000, 0),
		(8, 2_359_296, 6144, 3456, 70_778_880, 12_000, 30_000),
		(9, 2_359_296, 6144, 3456, 141_557_760, 20_000, 50_000),
		(12, 8_912_896, 8192, 4352, 267_386_880, 30_000, 100_000),
		(13, 8_912_896, 8192, 4352, 534_773_760, 40_000, 160_000),
		(14, 8_912_896, 8192, 4352, 1_069_547_520, 60_000, 240_000),
		(16, 35_651_584, 16384, 8704, 1_069_547_520, 60_000, 240_000),
		(17, 35_651_584, 16384, 8704, 2_139_095_040, 100_000, 480_000),
		(18, 35_651_584, 16384, 8704, 4_278_190_080, 160_000, 800_000),
	];
	for high in [false, true] {
		for (index, pixels, w, h, rate, main_kbps, high_kbps) in levels {
			let max_bitrate = 1000 * if high { high_kbps } else { main_kbps };
			let header_rate = if index < 8 { 150 } else { 300 };
			if area <= pixels
				&& width <= w
				&& height <= h
				&& area * fps <= rate
				&& fps <= header_rate
				&& bitrate <= max_bitrate
			{
				return Some(Level { index, high });
			}
		}
	}
	None
}

pub(super) struct Stream {
	pub(super) coded: (u32, u32),
	tools: Tools,
	level: Level,
	sequence: Vec<u8>,
}

impl Stream {
	pub(super) fn new(
		display: &Display,
		entrypoint: VAEntrypoint::Type,
		attrs: &[va::VASurfaceAttrib],
		config: &Config,
	) -> Result<Self, Error> {
		let tools = Tools::query(display, entrypoint)?;
		let level = level(config.width, config.height, config.framerate, config.bitrate.get()).ok_or_else(|| {
			Error::Limit(format!(
				"{}x{} at {} fps and {} bps exceeds the supported single-tile AV1 levels",
				config.width, config.height, config.framerate, config.bitrate
			))
		})?;
		let (x, y) = round(super::alignment(attrs));
		let coded = (config.width.next_multiple_of(x), config.height.next_multiple_of(y));
		Ok(Self {
			coded,
			tools,
			level,
			sequence: sequence_header(config, level),
		})
	}

	pub(super) fn buffers<T>(
		&self,
		picture_out: &mut Picture<crate::PictureNew, T>,
		config: &Config,
		info: &PictureInfo<'_>,
		qp: (u8, u8),
	) -> Result<(), Error> {
		if info.idr {
			let mut seq = va::VAEncSequenceParameterBufferAV1 {
				seq_profile: 0,
				seq_level_idx: self.level.index,
				seq_tier: u8::from(self.level.high),
				hierarchical_flag: 0,
				intra_period: config.gop.get(),
				ip_period: 1,
				bits_per_second: info.bitrate,
				seq_fields: va::_VAEncSequenceParameterBufferAV1__bindgen_ty_1 { value: 0 },
				order_hint_bits_minus_1: 7,
				va_reserved: Default::default(),
			};
			// SAFETY: the zeroed union contains only integer fields.
			unsafe {
				seq.seq_fields.bits.set_enable_order_hint(1);
				seq.seq_fields.bits.set_enable_cdef(1);
				seq.seq_fields.bits.set_subsampling_x(1);
				seq.seq_fields.bits.set_subsampling_y(1);
			}
			picture_out.add_param(&seq)?;
		}
		let mut pic = va::VAEncPictureParameterBufferAV1 {
			frame_width_minus_1: (config.width - 1) as u16,
			frame_height_minus_1: (config.height - 1) as u16,
			reconstructed_frame: info.recon,
			coded_buf: info.coded.id(),
			reference_frames: [VA_INVALID_ID; 8],
			ref_frame_idx: [0; 7],
			hierarchical_level_plus1: 0,
			primary_ref_frame: if info.idr { 7 } else { 0 },
			order_hint: info.count as u8,
			refresh_frame_flags: if info.idr { 255 } else { 1 << (info.count & 1) },
			reserved8bits1: 0,
			ref_frame_ctrl_l0: va::VARefFrameCtrlAV1 { value: 0 },
			ref_frame_ctrl_l1: va::VARefFrameCtrlAV1 { value: 0 },
			picture_flags: va::_VAEncPictureParameterBufferAV1__bindgen_ty_1 { value: 0 },
			seg_id_block_size: 0,
			num_tile_groups_minus1: 0,
			temporal_id: 0,
			filter_level: [0; 2],
			filter_level_u: 0,
			filter_level_v: 0,
			loop_filter_flags: va::_VAEncPictureParameterBufferAV1__bindgen_ty_2 { value: 0 },
			superres_scale_denominator: 0,
			interpolation_filter: 0,
			ref_deltas: [0; 8],
			mode_deltas: [0; 2],
			base_qindex: qp.0.midpoint(qp.1).max(1),
			y_dc_delta_q: 0,
			u_dc_delta_q: 0,
			u_ac_delta_q: 0,
			v_dc_delta_q: 0,
			v_ac_delta_q: 0,
			min_base_qindex: qp.0.max(1),
			max_base_qindex: qp.1,
			qmatrix_flags: va::_VAEncPictureParameterBufferAV1__bindgen_ty_3 { value: 0 },
			reserved16bits1: 0,
			mode_control_flags: va::_VAEncPictureParameterBufferAV1__bindgen_ty_4 { value: 0 },
			segments: va::VAEncSegParamAV1 {
				seg_flags: va::_VAEncSegParamAV1__bindgen_ty_1 { value: 0 },
				segment_number: 0,
				feature_data: [[0; 8]; 8],
				feature_mask: [0; 8],
				va_reserved: Default::default(),
			},
			tile_cols: 1,
			tile_rows: 1,
			reserved16bits2: 0,
			width_in_sbs_minus_1: [0; 63],
			height_in_sbs_minus_1: [0; 63],
			context_update_tile_id: 0,
			cdef_damping_minus_3: 0,
			cdef_bits: 0,
			cdef_y_strengths: [0; 8],
			cdef_uv_strengths: [0; 8],
			loop_restoration_flags: va::_VAEncPictureParameterBufferAV1__bindgen_ty_5 { value: 0 },
			wm: [va::VAEncWarpedMotionParamsAV1 {
				wmtype: 0,
				wmmat: [0; 8],
				invalid: 0,
				va_reserved: Default::default(),
			}; 7],
			bit_offset_qindex: 0,
			bit_offset_segmentation: 0,
			bit_offset_loopfilter_params: 0,
			bit_offset_cdef_params: 0,
			size_in_bits_cdef_params: 0,
			byte_offset_frame_hdr_obu_size: 0,
			size_in_bits_frame_hdr_obu: 0,
			tile_group_obu_hdr_info: va::_VAEncPictureParameterBufferAV1__bindgen_ty_6 { value: 0 },
			number_skip_frames: 0,
			reserved16bits3: 0,
			skip_frames_reduced_size: 0,
			va_reserved: Default::default(),
		};
		if let Some(reference) = &info.reference {
			let last = (reference.count & 1) as usize;
			pic.reference_frames[last] = reference.surface;
			pic.ref_frame_idx.fill(last as u8);
			// SAFETY: all members of this initialized union are integer bitfields.
			unsafe {
				pic.ref_frame_ctrl_l0.fields.set_search_idx0(1); // LAST_FRAME
			}
		}
		// SAFETY: the initialized unions contain only integer fields.
		unsafe {
			pic.picture_flags.bits.set_frame_type(u32::from(!info.idr));
			pic.picture_flags.bits.set_error_resilient_mode(u32::from(info.idr));
			pic.mode_control_flags.bits.set_tx_mode(self.tools.tx_mode);
			pic.tile_group_obu_hdr_info.bits.set_obu_has_size_field(1);
		}
		pic.width_in_sbs_minus_1[0] = ((config.width - 1) / SB) as u16;
		pic.height_in_sbs_minus_1[0] = ((config.height - 1) / SB) as u16;
		let mut prefix = DELIMITER.len();
		if info.idr {
			prefix += self.sequence.len();
		}
		pic.byte_offset_frame_hdr_obu_size = prefix as u32 + 1;
		let frame = frame_header(&mut pic, info.idr, &self.tools);
		picture_out.add_param(&pic)?;
		let tile = va::VAEncTileGroupBufferAV1 {
			tg_start: 0,
			tg_end: 0,
			va_reserved: Default::default(),
		};
		picture_out.add_param(&tile)?;
		packed_header(
			picture_out,
			VAEncPackedHeaderType::VAEncPackedHeaderRawData,
			&DELIMITER,
			16,
		)?;
		if info.idr {
			packed_header(
				picture_out,
				VAEncPackedHeaderType::VAEncPackedHeaderSequence,
				&self.sequence,
				self.sequence.len() * 8,
			)?;
		}
		packed_header(
			picture_out,
			VAEncPackedHeaderType::VAEncPackedHeaderPicture,
			&frame,
			frame.len() * 8,
		)?;
		Ok(())
	}
}

// All headers here fit in one LEB128 digit. The frame header reserves the
// driver's fixed number of digits for a size rewrite after rate control.
fn obu(kind: u8, size_bytes: u32, mut bits: Rbsp) -> Vec<u8> {
	bits.trailing();
	let payload = bits.finish();
	debug_assert!(payload.len() < 128);
	let mut out = vec![(kind << 3) | 2, payload.len() as u8];
	for _ in 1..size_bytes {
		*out.last_mut().unwrap() |= 0x80;
		out.push(0);
	}
	out.extend(payload);
	out
}

fn sequence_header(config: &Config, level: Level) -> Vec<u8> {
	let mut w = Rbsp::default();
	w.bits(24, 0); // profile 0, one operating point, no timing or decoder model
	w.bits(5, level.index.into());
	if level.index > 7 {
		w.flag(level.high);
	}
	let width = config.width.ilog2() + 1;
	let height = config.height.ilog2() + 1;
	w.bits(4, width - 1);
	w.bits(4, height - 1);
	w.bits(width, config.width - 1);
	w.bits(height, config.height - 1);
	w.bits(8, 0); // no frame IDs, 64x64 superblocks, no optional prediction tools
	w.flag(true); // enable_order_hint
	w.bits(4, 0); // no joint compound, reference MVs or screen content tools
	w.bits(3, 7); // order_hint_bits_minus_1
	w.bits(3, 0b010); // CDEF only
	w.bits(3, 1); // eight-bit color, color_description_present_flag
	let (primaries, transfer, matrix) = config.color.vui();
	for code in [primaries, transfer, matrix] {
		w.bits(8, code.into());
	}
	w.flag(config.color.full_range);
	w.bits(4, 0); // unknown chroma position, shared UV qdelta, no film grain
	obu(1, 1, w)
}

fn frame_header(pic: &mut va::VAEncPictureParameterBufferAV1, key: bool, tools: &Tools) -> Vec<u8> {
	let mut w = Rbsp::default();
	let prefix = 8 * (1 + tools.size_bytes);
	w.flag(false); // show_existing_frame
	w.bits(2, u32::from(!key));
	w.flag(true); // show_frame
	if !key {
		w.flag(false); // error_resilient_mode
	}
	w.bits(2, 0); // update CDF, no size override
	w.bits(8, pic.order_hint.into());
	if !key {
		w.bits(3, pic.primary_ref_frame.into());
		w.bits(8, pic.refresh_frame_flags.into());
		w.flag(false); // frame_refs_short_signaling
		for slot in pic.ref_frame_idx {
			w.bits(3, slot.into());
		}
	}
	w.flag(false); // render size equals frame size
	if !key {
		w.bits(5, 0); // no high-precision MVs, fixed eight-tap filter, no motion mode switch
	}
	w.flag(false); // allow frame-end CDF update
	w.flag(true); // uniform_tile_spacing_flag
	if pic.frame_width_minus_1 >= SB as u16 {
		w.flag(false);
	}
	if pic.frame_height_minus_1 >= SB as u16 {
		w.flag(false);
	}
	pic.bit_offset_qindex = prefix + w.len();
	w.bits(8, pic.base_qindex.into());
	w.bits(4, 0); // three zero delta Qs and no quantizer matrix

	// No automatic segmentation. libva requires bit_offset_segmentation to be zero.
	w.bits(2, 0); // segmentation_enabled and delta_q_present
	pic.bit_offset_loopfilter_params = prefix + w.len();
	w.bits(16, 0); // both Y levels zero, no chroma levels, sharpness or deltas
	pic.bit_offset_cdef_params = prefix + w.len();
	w.bits(16, 0); // damping, cdef_bits, one pair of strengths
	pic.size_in_bits_cdef_params = prefix + w.len() - pic.bit_offset_cdef_params;
	w.flag(tools.tx_mode == 2);
	if !key {
		w.flag(false); // single reference
	}
	w.flag(false); // reduced_tx_set
	if !key {
		w.bits(7, 0); // identity global motion for all references
	}
	pic.size_in_bits_frame_hdr_obu = prefix + w.len() + 1; // through trailing_one_bit
	obu(3, tools.size_bytes, w)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn av1_level_covers_size_rate_and_bitrate() {
		let index = |w, h, fps, bps| level(w, h, fps, bps).map(|l| (l.index, l.high));
		assert_eq!(index(426, 240, 30, 1_500_000), Some((0, false)));
		assert_eq!(index(640, 360, 30, 2_000_000), Some((1, false)));
		assert_eq!(index(640, 480, 30, 2_000_000), Some((4, false)));
		assert_eq!(index(1280, 720, 30, 6_000_000), Some((5, false)));
		assert_eq!(index(1920, 1080, 30, 12_000_000), Some((8, false)));
		assert_eq!(index(1920, 1080, 30, 12_000_001), Some((9, false)));
		assert_eq!(index(1920, 1080, 60, 4_000_000), Some((9, false)));
		assert_eq!(index(3840, 2160, 60, 40_000_000), Some((13, false)));
		assert_eq!(index(3840, 2160, 60, 160_000_001), Some((14, true)));
		assert_eq!(index(4096, 32, 30, 1_000_000), Some((4, false)));
		assert_eq!(index(1440, 2560, 30, 8_000_000), Some((12, false)));
		assert_eq!(index(2176, 3840, 30, 20_000_000), Some((12, false)));
		assert_eq!(index(4096, 2304, 60, 40_000_000), Some((16, false)));
		assert_eq!(index(4096, 2368, 30, 8_000_000), None);
		assert_eq!(index(4098, 128, 30, 8_000_000), None);
		assert_eq!(index(256, 8706, 30, 8_000_000), None);
		// The visible area fits but the 64×64 superblocks do not.
		assert_eq!(index(4034, 2306, 30, 8_000_000), None);
		assert_eq!(index(320, 240, 151, 1_000_000), Some((8, false)));
		assert_eq!(index(320, 240, 301, 1_000_000), None);
		assert_eq!(index(3840, 2160, 120, 40_000_000), None);
		assert_eq!(index(640, 480, 30, 800_000_001), None);
	}

	#[test]
	fn sequence_signals_tier_only_from_level_four() {
		let config = crate::testing::encode_config(640, 480, 2_000_000, 30);
		// After the five-bit level, the next bit is either tier or the
		// high bit of frame_width_bits_minus_1 (9 for 640 pixels).
		for (bps, byte) in [
			(2_000_000, 0b0010_0100),
			(12_000_000, 0b0100_0010),
			(180_000_000, 0b0111_0110),
		] {
			let level = level(config.width, config.height, config.framerate, bps).unwrap();
			let header = sequence_header(&config, level);
			assert_eq!(header[5], byte);
		}
	}

	#[test]
	fn required_capabilities() {
		let attrs = [0x1000, 0x1f, 0xfc7, PACKED, 1];
		let tools = Tools::from_attrs(attrs).unwrap();
		assert_eq!((tools.size_bytes, tools.tx_mode), (2, 2));
		for (index, value) in [
			(0, 2),
			(1, 0),
			(2, 0),
			(3, PACKED & !VA_ENC_PACKED_HEADER_RAW_DATA),
			(4, 0),
			(0, VA_ATTRIB_NOT_SUPPORTED),
		] {
			let mut missing = attrs;
			missing[index] = value;
			assert!(Tools::from_attrs(missing).is_err());
		}
	}

	#[test]
	fn header_offsets_include_the_obu_header_and_fixed_length_size() {
		let tools = Tools {
			size_bytes: 2,
			tx_mode: 2,
		};
		for (key, qindex, end) in [(true, 43, 92), (false, 82, 139)] {
			let mut pic = va::VAEncPictureParameterBufferAV1 {
				frame_width_minus_1: 639,
				frame_height_minus_1: 479,
				base_qindex: 0xa5,
				..Default::default()
			};
			let frame = frame_header(&mut pic, key, &tools);
			assert_eq!(&frame[..3], &[0x1a, 0x80 | (frame.len() as u8 - 3), 0]);
			assert_eq!(pic.bit_offset_qindex, qindex);
			let bit = |i: u32| frame[i as usize / 8] >> (7 - i % 8) & 1;
			assert_eq!((qindex..qindex + 8).fold(0, |v, i| v << 1 | bit(i)), 0xa5);
			assert_eq!(pic.bit_offset_segmentation, 0);
			assert_eq!(pic.bit_offset_loopfilter_params, qindex + 14);
			assert_eq!(pic.bit_offset_cdef_params, qindex + 30);
			assert_eq!(pic.size_in_bits_cdef_params, 16);
			assert_eq!(pic.size_in_bits_frame_hdr_obu, end);
			assert_eq!(bit(end - 1), 1);
			assert!((end..frame.len() as u32 * 8).all(|i| bit(i) == 0));
		}
	}
}
