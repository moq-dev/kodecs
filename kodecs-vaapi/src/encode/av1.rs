//! AV1 Main profile, with one tile, a low-delay LAST_FRAME reference and no reordering.
//! The packed OBUs and VA parameters describe the same picture, including the
//! positions at which the rate controller patches its quantizer and filters.

use super::{Config, Error, PictureInfo, packed_header};
use crate::api::{self, Av1Level as Level, Av1Tools as Tools, av1_level as level};

use crate::{
	Display, Picture, VAConfigAttrib, VAConfigAttribType as Attr, VAEncPackedHeaderType, VAEntrypoint, VAProfile,
	bindings as va,
};

#[cfg(test)]
use crate::{VA_ENC_PACKED_HEADER_PICTURE, VA_ENC_PACKED_HEADER_RAW_DATA, VA_ENC_PACKED_HEADER_SEQUENCE};
#[cfg(test)]
const PACKED: u32 = VA_ENC_PACKED_HEADER_RAW_DATA | VA_ENC_PACKED_HEADER_SEQUENCE | VA_ENC_PACKED_HEADER_PICTURE;
#[cfg(test)]
const SB: u32 = 64;
const DELIMITER: [u8; 2] = [0x12, 0];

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
		use api::Av1Error::*;
		api::av1_tools(attrs).map_err(|error| {
			Error::Unsupported(
				match error {
					Missing => "missing AV1 encode capabilities",
					Packed => "AV1 needs packed sequence, picture and raw headers",
					Reference => "AV1 needs one forward reference",
					Required => "driver requires an AV1 coding tool this encoder leaves off",
					Filter => "AV1 needs eight-tap interpolation",
					Transform => "no supported AV1 transform mode",
				}
				.into(),
			)
		})
	}
}

pub(super) struct Stream {
	pub(super) coded: (u32, u32),
	pub(super) tools: Tools,
	level: Level,
	pub(super) sequence: api::Obu,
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
		let unit = api::alignment(super::alignment(attrs), 64);
		let coded = api::coded(config.width, config.height, unit)
			.ok_or_else(|| Error::Limit("AV1 dimensions overflow".into()))?;
		Ok(Self {
			coded,
			tools,
			level,
			sequence: api::av1_sequence(
				config.width,
				config.height,
				level,
				config.color.vui(),
				config.color.full_range,
			)
			.ok_or_else(|| Error::Invalid("invalid AV1 sequence".into()))?,
		})
	}

	pub(super) fn buffers<T>(
		&self,
		picture_out: &mut Picture<crate::PictureNew, T>,
		config: &Config,
		info: &PictureInfo<'_>,
		qp: (u8, u8),
		plan: &api::Av1Frame,
	) -> Result<(), Error> {
		if info.prepared.job.key {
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
			frame_width_minus_1: plan.width,
			frame_height_minus_1: plan.height,
			reconstructed_frame: info.recon,
			coded_buf: info.coded.id(),
			reference_frames: plan.references,
			ref_frame_idx: [plan.last; 7],
			hierarchical_level_plus1: 0,
			primary_ref_frame: plan.primary,
			order_hint: plan.order,
			refresh_frame_flags: plan.refresh,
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
			base_qindex: plan.qindex,
			y_dc_delta_q: 0,
			u_dc_delta_q: 0,
			u_ac_delta_q: 0,
			v_dc_delta_q: 0,
			v_ac_delta_q: 0,
			min_base_qindex: plan.floor,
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
			bit_offset_qindex: plan.q_offset,
			bit_offset_segmentation: 0,
			bit_offset_loopfilter_params: plan.filter_offset,
			bit_offset_cdef_params: plan.cdef_offset,
			size_in_bits_cdef_params: 16,
			byte_offset_frame_hdr_obu_size: plan.byte_offset,
			size_in_bits_frame_hdr_obu: plan.end,
			tile_group_obu_hdr_info: va::_VAEncPictureParameterBufferAV1__bindgen_ty_6 { value: 0 },
			number_skip_frames: 0,
			reserved16bits3: 0,
			skip_frames_reduced_size: 0,
			va_reserved: Default::default(),
		};
		// SAFETY: every member of each initialized union is an integer bitfield.
		unsafe {
			pic.ref_frame_ctrl_l0.fields.set_search_idx0(plan.search);
			pic.picture_flags.bits.set_frame_type(plan.frame_type);
			pic.picture_flags
				.bits
				.set_error_resilient_mode(u32::from(info.prepared.job.key));
			pic.mode_control_flags.bits.set_tx_mode(self.tools.tx_mode);
			pic.tile_group_obu_hdr_info.bits.set_obu_has_size_field(1);
		}
		pic.width_in_sbs_minus_1[0] = plan.sb_width;
		pic.height_in_sbs_minus_1[0] = plan.sb_height;
		let frame = &plan.header.bytes[..plan.header.len];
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
		if info.prepared.job.key {
			packed_header(
				picture_out,
				VAEncPackedHeaderType::VAEncPackedHeaderSequence,
				&self.sequence.bytes[..self.sequence.len],
				self.sequence.len * 8,
			)?;
		}
		packed_header(
			picture_out,
			VAEncPackedHeaderType::VAEncPackedHeaderPicture,
			frame,
			frame.len() * 8,
		)?;
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::super::bits::Rbsp;
	use super::*;
	use crate::VA_ATTRIB_NOT_SUPPORTED;

	// Original bit-by-bit writer retained as an independent wire oracle.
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

	#[test]
	fn obu_bytes_match_the_original_writer() {
		for (w, h) in [(16, 16), (64, 66), (640, 480), (1920, 1080), (4096, 2304)] {
			let config = crate::testing::encode_config(w, h, 2_000_000, 30);
			let level = level(w, h, 30, 2_000_000).unwrap();
			let sequence = api::av1_sequence(w, h, level, config.color.vui(), config.color.full_range).unwrap();
			assert_eq!(&sequence.bytes[..sequence.len], sequence_header(&config, level));
			for (size_bytes, tx_mode, count) in [(1, 1, 0u32), (2, 2, 1), (3, 2, 2), (4, 1, 257)] {
				let tools = Tools { size_bytes, tx_mode };
				let key = count == 0;
				let mut pic = va::VAEncPictureParameterBufferAV1 {
					frame_width_minus_1: (w - 1) as u16,
					frame_height_minus_1: (h - 1) as u16,
					primary_ref_frame: if key { 7 } else { 0 },
					order_hint: count as u8,
					refresh_frame_flags: if key { 255 } else { 1 << (count & 1) },
					ref_frame_idx: [(count.wrapping_sub(1) & 1) as u8; 7],
					base_qindex: 143,
					..Default::default()
				};
				let expected = frame_header(&mut pic, key, &tools);
				let q = api::Queue {
					pending: 0,
					previous: count.checked_sub(1).map(|n| (0, n)),
					count,
					period: 300,
					idrs: 0,
					force: false,
					vbr: false,
					bitrate: 2_000_000,
					fps: 30,
					qp: (32, 255),
					reset: false,
				};
				let api::Parameters::Av1(p) = api::prepare(q, &[9, 10], api::Syntax::Av1(tools, (w, h), sequence.len))
					.unwrap()
					.params
				else {
					panic!()
				};
				assert_eq!(&p.header.bytes[..p.header.len], expected);
				assert_eq!(
					(p.q_offset, p.filter_offset, p.cdef_offset, p.end),
					(
						pic.bit_offset_qindex,
						pic.bit_offset_loopfilter_params,
						pic.bit_offset_cdef_params,
						pic.size_in_bits_frame_hdr_obu
					)
				);
			}
		}
	}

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
			let obu = api::av1_sequence(
				config.width,
				config.height,
				level,
				config.color.vui(),
				config.color.full_range,
			)
			.unwrap();
			assert_eq!(&obu.bytes[..obu.len], header);
			assert_eq!(obu.bytes[5], byte);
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
