//! The slice header (7.3.3), of frames and fields, without slice groups.

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

use super::bits::{BitReader, Error};
use super::nal::{NaluHeader, NaluType};
use super::pps::Pps;
use super::sps::{PicOrderCnt, Sps};

/// One `ref_pic_list_modification()` operation (7.3.3.1).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Modification {
	/// `modification_of_pic_nums_idc`: 0 to 2.
	pub idc: u8,
	/// `abs_diff_pic_num_minus1` for 0 and 1, below `MaxPicNum`; `long_term_pic_num` for 2.
	pub value: u32,
}

/// One reference's explicit weights (7.3.3.2), or their inferred defaults.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Weight {
	/// `luma_weight_lX`, in -128..=127, or `2^luma_log2_weight_denom`.
	pub luma_weight: i32,
	/// `luma_offset_lX`, in -128..=127.
	pub luma_offset: i32,
	/// `chroma_weight_lX` for Cb and Cr, each in -128..=127, or `2^chroma_log2_weight_denom`.
	pub chroma_weight: [i32; 2],
	/// `chroma_offset_lX` for Cb and Cr, each in -128..=127.
	pub chroma_offset: [i32; 2],
}

/// `pred_weight_table()` (7.3.3.2).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeightTable {
	/// `luma_log2_weight_denom`, up to 7.
	pub luma_log2_denom: u8,
	/// `chroma_log2_weight_denom`, up to 7.
	pub chroma_log2_denom: u8,
	/// One per list 0 reference.
	pub l0: Vec<Weight>,
	/// One per list 1 reference; empty outside B slices.
	pub l1: Vec<Weight>,
}

/// One `memory_management_control_operation` (7.3.3.3).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mmco {
	/// 1: unmark the short-term picture `difference_of_pic_nums_minus1 + 1` back.
	ForgetShort(u32),
	/// 2: unmark long-term picture `long_term_pic_num`.
	ForgetLong(u32),
	/// 3: make the short-term picture `difference_of_pic_nums_minus1 + 1` back long-term,
	/// at `long_term_frame_idx`.
	ShortToLong(u32, u32),
	/// 4: `max_long_term_frame_idx_plus1`.
	MaxLong(u32),
	/// 5: unmark every reference picture.
	ForgetAll,
	/// 6: make the current picture long-term at `long_term_frame_idx`.
	CurrentToLong(u32),
}

/// `dec_ref_pic_marking()` (7.3.3.3).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Marking {
	/// An IDR picture's `no_output_of_prior_pics_flag` and `long_term_reference_flag`.
	Idr(bool, bool),
	/// The sliding window.
	Sliding,
	/// Explicit operations, at most `2 * max_num_ref_frames + 3` of them in a frame and
	/// `4 * max_num_ref_frames + 3` in a field.
	Adaptive(Vec<Mmco>),
}

/// `slice_type % 5` (Table 7-6).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SliceType {
	/// P: list 0 prediction.
	P,
	/// B: list 0 and 1 prediction.
	B,
	/// I: intra only.
	I,
	/// SP: switching P, in the Extended profile.
	Sp,
	/// SI: switching I, in the Extended profile.
	Si,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl SliceType {
	/// Whether the slice predicts from reference list 0: P, SP, and B.
	pub fn inter(self) -> bool {
		matches!(self, SliceType::P | SliceType::Sp | SliceType::B)
	}
}

/// A slice header (7.3.3).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SliceHeader {
	/// Size of the NAL and slice headers in bits, excluding emulation prevention bytes.
	pub header_bit_size: usize,
	/// `first_mb_in_slice`, below `PicSizeInMbs`, or half of it in an MBAFF frame.
	pub first_mb_in_slice: u32,
	/// `slice_type`, of 0 to 9: over 4 means every slice of the picture has this type.
	pub slice_type_raw: u8,
	/// `slice_type % 5`.
	pub slice_type: SliceType,
	/// `pic_parameter_set_id`.
	pub pps_id: u8,
	/// `colour_plane_id`, up to 2, with separate colour planes; 0 otherwise.
	pub colour_plane_id: u8,
	/// `frame_num`, below `MaxFrameNum`.
	pub frame_num: u32,
	/// `field_pic_flag`: the picture is one field.
	pub field_pic: bool,
	/// `bottom_field_flag`: the field is the bottom one.
	pub bottom_field: bool,
	/// `idr_pic_id`, in IDR pictures, up to 65535.
	pub idr_pic_id: Option<u32>,
	/// `pic_order_cnt_lsb`, below `MaxPicOrderCntLsb`.
	pub pic_order_cnt_lsb: u32,
	/// `delta_pic_order_cnt_bottom`, 0 in a field.
	pub delta_pic_order_cnt_bottom: i32,
	/// `delta_pic_order_cnt[0]` and `[1]`; `[1]` is 0 in a field.
	pub delta_pic_order_cnt: [i32; 2],
	/// `redundant_pic_cnt`, up to 127.
	pub redundant_pic_cnt: u8,
	/// `direct_spatial_mv_pred_flag`.
	pub direct_spatial_mv_pred: bool,
	/// `num_ref_idx_l0_active_minus1 + 1` for P, SP, and B slices, up to 16 in a frame and 32
	/// in a field; 0 otherwise.
	pub num_ref_idx_l0_active: u8,
	/// `num_ref_idx_l1_active_minus1 + 1` for B slices, up to 16 in a frame and 32 in a field;
	/// 0 otherwise.
	pub num_ref_idx_l1_active: u8,
	/// List 0's modifications, at most `num_ref_idx_l0_active`, when signalled.
	pub modification_l0: Option<Vec<Modification>>,
	/// List 1's modifications, at most `num_ref_idx_l1_active`, when signalled.
	pub modification_l1: Option<Vec<Modification>>,
	/// The explicit weights, when the PPS asks for them.
	pub weights: Option<WeightTable>,
	/// Reference marking, in reference pictures.
	pub marking: Option<Marking>,
	/// `cabac_init_idc`, up to 2.
	pub cabac_init_idc: u8,
	/// `SliceQPY`, in `-QpBdOffsetY..=51`.
	pub slice_qp: i32,
	/// `sp_for_switch_flag`, in SP slices.
	pub sp_for_switch: bool,
	/// `QSY`, in 0..=51, in SP and SI slices; 0 otherwise.
	pub slice_qs: i32,
	/// `disable_deblocking_filter_idc`, up to 2.
	pub disable_deblocking_filter_idc: u8,
	/// `slice_alpha_c0_offset_div2`, in -6..=6.
	pub slice_alpha_c0_offset_div2: i32,
	/// `slice_beta_offset_div2`, in -6..=6.
	pub slice_beta_offset_div2: i32,
}

#[cfg(verus_keep_ghost)]
verus! {
impl SliceHeader {
	/// What the parser guarantees: every list is within the sizes the SPS and PPS imply.
	pub open spec fn wf(&self, sps: &Sps) -> bool {
		&&& self.first_mb_in_slice < sps.width_mbs * sps.height_mbs
		&&& self.num_ref_idx_l0_active <= 32
		&&& self.num_ref_idx_l1_active <= 32
		&&& self.modification_l0 matches Some(m) ==> m.len() <= self.num_ref_idx_l0_active
		&&& self.modification_l1 matches Some(m) ==> m.len() <= self.num_ref_idx_l1_active
		&&& self.weights matches Some(w) ==> w.l0.len() == self.num_ref_idx_l0_active
			&& w.l1.len() <= self.num_ref_idx_l1_active
		&&& self.marking matches Some(Marking::Adaptive(ops)) ==> ops.len() <= 4
			* sps.max_num_ref_frames + 3
		&&& -36 <= self.slice_qp <= 51
	}
}
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl SliceHeader {
	/// Reads the PPS id, to find the parameter sets a slice header needs before parsing the rest.
	pub fn pps_id(rbsp: &[u8]) -> Result<u8, Error> {
		let mut reader = BitReader::rbsp(rbsp, true)?;
		reader.read_ue()?;
		reader.read_ue_max(9)?;
		Ok(reader.read_ue_max(255)? as u8)
	}

	/// Parses a slice's RBSP up to its slice data, against its PPS and that PPS's SPS. A slice
	/// data partition A holds the same header.
	#[cfg_attr(verus_keep_ghost, verus_spec(res =>
		requires
			sps.wf(),
			pps.wf(),
		ensures
			res matches Ok(h) ==> h.wf(sps),
	))]
	pub(super) fn parse(rbsp: &[u8], nal: NaluHeader, sps: &Sps, pps: &Pps) -> Result<SliceHeader, Error> {
		let idr = match nal.type_ {
			NaluType::Slice | NaluType::SliceDpa => false,
			NaluType::SliceIdr => true,
			// Partitions B and C, which hold no header, and the MVC and SVC extensions.
			_ => return Err(Error::Unsupported),
		};
		let mut reader = BitReader::rbsp(rbsp, true)?;
		let r = &mut reader;
		proof! {
			sps.lemma_dpb_bounded();
		}
		let first_mb_in_slice = r.read_ue()?;
		let slice_type_raw = r.read_ue_max(9)? as u8;
		let slice_type = match slice_type_raw % 5 {
			0 => SliceType::P,
			1 => SliceType::B,
			2 => SliceType::I,
			3 => SliceType::Sp,
			_ => SliceType::Si,
		};
		// An IDR picture holds only I and SI slices (7.4.3).
		if idr && slice_type != SliceType::I && slice_type != SliceType::Si {
			return Err(Error::Range);
		}
		let pps_id = r.read_ue_max(255)? as u8;
		if pps_id != pps.id || pps.sps_id != sps.id {
			return Err(Error::Missing);
		}
		let colour_plane_id = if sps.separate_colour_plane {
			r.read_bits(2)? as u8
		} else {
			0
		};
		if colour_plane_id > 2 {
			return Err(Error::Range);
		}
		let frame_num = r.read_bits(sps.log2_max_frame_num as u32)?;
		let field_pic = !sps.frame_mbs_only && r.flag()?;
		let bottom_field = field_pic && r.flag()?;
		// A field holds half a frame's macroblocks, and an MBAFF frame addresses pairs (7.4.3).
		let frame_mbs = sps.width_mbs * sps.height_mbs;
		let first_mb_limit = if field_pic || sps.mb_adaptive_frame_field {
			frame_mbs / 2
		} else {
			frame_mbs
		};
		if first_mb_in_slice >= first_mb_limit {
			return Err(Error::Range);
		}
		// An IDR picture is a reference with frame_num 0 (7.4.1, 7.4.3).
		if idr && (frame_num != 0 || nal.ref_idc == 0) {
			return Err(Error::Range);
		}
		let idr_pic_id = if idr { Some(r.read_ue_max(65535)?) } else { None };

		// A field has no bottom field of its own to count from.
		let bottom_present = pps.bottom_field_pic_order_in_frame_present && !field_pic;
		let mut pic_order_cnt_lsb = 0;
		let mut delta_pic_order_cnt_bottom = 0;
		let mut delta_pic_order_cnt = [0, 0];
		match &sps.pic_order_cnt {
			PicOrderCnt::Lsb { log2_max_lsb } => {
				pic_order_cnt_lsb = r.read_bits(*log2_max_lsb as u32)?;
				if bottom_present {
					delta_pic_order_cnt_bottom = r.read_se()?;
				}
			}
			PicOrderCnt::Cycle { delta_always_zero, .. } => {
				if !*delta_always_zero {
					let first = r.read_se()?;
					let second = if bottom_present { r.read_se()? } else { 0 };
					delta_pic_order_cnt = [first, second];
				}
			}
			PicOrderCnt::Decode => {}
		}
		let redundant_pic_cnt = if pps.redundant_pic_cnt_present {
			r.read_ue_max(127)? as u8
		} else {
			0
		};
		let direct_spatial_mv_pred = if slice_type == SliceType::B { r.flag()? } else { false };

		// A frame's lists hold at most 16 references, and a field's 32 (7.4.3).
		let max_refs: u8 = if field_pic { 32 } else { 16 };
		let mut num_ref_idx_l0_active: u8 = 0;
		let mut num_ref_idx_l1_active: u8 = 0;
		if slice_type.inter() {
			num_ref_idx_l0_active = pps.num_ref_idx_l0_default_active;
			num_ref_idx_l1_active = if slice_type == SliceType::B {
				pps.num_ref_idx_l1_default_active
			} else {
				0
			};
			if r.flag()? {
				num_ref_idx_l0_active = (r.read_ue_max(max_refs as u32 - 1)? + 1) as u8;
				if slice_type == SliceType::B {
					num_ref_idx_l1_active = (r.read_ue_max(max_refs as u32 - 1)? + 1) as u8;
				}
			}
			if num_ref_idx_l0_active > max_refs || num_ref_idx_l1_active > max_refs {
				return Err(Error::Range);
			}
		}

		// MaxPicNum counts fields in a field (7.4.3).
		let log2_max_pic_num = sps.log2_max_frame_num as u32 + field_pic as u32;
		let max_pic_num: u32 = 1u32 << log2_max_pic_num;
		proof! {
			assert(1u32 << log2_max_pic_num > 0) by (bit_vector)
				requires
					log2_max_pic_num <= 17,
			;
		}
		let modification_l0 = if slice_type.inter() {
			modifications(r, num_ref_idx_l0_active, max_pic_num)?
		} else {
			None
		};
		let modification_l1 = if slice_type == SliceType::B {
			modifications(r, num_ref_idx_l1_active, max_pic_num)?
		} else {
			None
		};

		let p = slice_type == SliceType::P || slice_type == SliceType::Sp;
		let weights = if (pps.weighted_pred && p) || (pps.weighted_bipred_idc == 1 && slice_type == SliceType::B) {
			let chroma = sps.chroma_array_type() != 0;
			Some(weight_table(r, num_ref_idx_l0_active, num_ref_idx_l1_active, chroma)?)
		} else {
			None
		};

		let marking = if nal.ref_idc != 0 {
			Some(marking(r, idr, sps.max_num_ref_frames, field_pic)?)
		} else {
			None
		};

		let cabac_init_idc = if pps.entropy_coding_mode && slice_type.inter() {
			r.read_ue_max(2)? as u8
		} else {
			0
		};
		// SliceQPY is in -QpBdOffsetY..=51 (7.4.3).
		let qp_bd_offset = 6 * (sps.bit_depth_luma as i32 - 8);
		let slice_qp = r.read_se_bounded(-qp_bd_offset - pps.pic_init_qp, 51 - pps.pic_init_qp)? + pps.pic_init_qp;
		let mut sp_for_switch = false;
		let mut slice_qs = 0;
		if slice_type == SliceType::Sp || slice_type == SliceType::Si {
			sp_for_switch = slice_type == SliceType::Sp && r.flag()?;
			slice_qs = r.read_se_bounded(-pps.pic_init_qs, 51 - pps.pic_init_qs)? + pps.pic_init_qs;
		}

		let mut disable_deblocking_filter_idc = 0;
		let mut slice_alpha_c0_offset_div2 = 0;
		let mut slice_beta_offset_div2 = 0;
		if pps.deblocking_filter_control_present {
			disable_deblocking_filter_idc = r.read_ue_max(2)? as u8;
			if disable_deblocking_filter_idc != 1 {
				slice_alpha_c0_offset_div2 = r.read_se_bounded(-6, 6)?;
				slice_beta_offset_div2 = r.read_se_bounded(-6, 6)?;
			}
		}

		// slice_data() holds at least one macroblock.
		if !r.more_data() {
			return Err(Error::Eof);
		}

		Ok(SliceHeader {
			header_bit_size: r.position().checked_add(8).ok_or(Error::Range)?,
			first_mb_in_slice,
			slice_type_raw,
			slice_type,
			pps_id,
			colour_plane_id,
			frame_num,
			field_pic,
			bottom_field,
			idr_pic_id,
			pic_order_cnt_lsb,
			delta_pic_order_cnt_bottom,
			delta_pic_order_cnt,
			redundant_pic_cnt,
			direct_spatial_mv_pred,
			num_ref_idx_l0_active,
			num_ref_idx_l1_active,
			modification_l0,
			modification_l1,
			weights,
			marking,
			cabac_init_idc,
			slice_qp,
			sp_for_switch,
			slice_qs,
			disable_deblocking_filter_idc,
			slice_alpha_c0_offset_div2,
			slice_beta_offset_div2,
		})
	}
}

/// Reads one list's `ref_pic_list_modification_flag_lX` and its operations (7.3.3.1).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(res =>
	requires
		old(r).wf(),
		max_pic_num > 0,
	ensures
		final(r).wf(),
		res matches Ok(Some(m)) ==> m.len() <= active,
))]
fn modifications(r: &mut BitReader, active: u8, max_pic_num: u32) -> Result<Option<Vec<Modification>>, Error> {
	if !r.flag()? {
		return Ok(None);
	}
	let mut ops: Vec<Modification> = Vec::new();
	#[cfg_attr(verus_keep_ghost, verus_spec(
		invariant
			r.wf(),
			max_pic_num > 0,
			ops.len() <= active,
		decreases active - ops.len(),
	))]
	loop {
		let idc = r.read_ue_max(3)? as u8;
		if idc == 3 {
			return Ok(Some(ops));
		}
		// At most num_ref_idx_lX_active_minus1 + 1 operations before the end (7.4.3.1).
		if ops.len() == active as usize {
			return Err(Error::Range);
		}
		let value = if idc == 2 {
			r.read_ue()?
		} else {
			r.read_ue_max(max_pic_num - 1)?
		};
		ops.push(Modification { idc, value });
	}
}

/// Reads one reference's weights, or infers them (7.4.3.2); chroma weights only with `chroma`.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(res =>
	requires
		old(r).wf(),
		luma_log2_denom <= 7,
		chroma_log2_denom <= 7,
	ensures
		final(r).wf(),
))]
fn weight(r: &mut BitReader, luma_log2_denom: u8, chroma_log2_denom: u8, chroma: bool) -> Result<Weight, Error> {
	let mut w = Weight {
		luma_weight: 1i32 << luma_log2_denom,
		luma_offset: 0,
		chroma_weight: [1i32 << chroma_log2_denom, 1i32 << chroma_log2_denom],
		chroma_offset: [0, 0],
	};
	if r.flag()? {
		w.luma_weight = r.read_se_bounded(-128, 127)?;
		w.luma_offset = r.read_se_bounded(-128, 127)?;
	}
	if chroma && r.flag()? {
		let cb_weight = r.read_se_bounded(-128, 127)?;
		let cb_offset = r.read_se_bounded(-128, 127)?;
		let cr_weight = r.read_se_bounded(-128, 127)?;
		let cr_offset = r.read_se_bounded(-128, 127)?;
		w.chroma_weight = [cb_weight, cr_weight];
		w.chroma_offset = [cb_offset, cr_offset];
	}
	Ok(w)
}

/// Reads `count` weights.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(res =>
	requires
		old(r).wf(),
		luma_log2_denom <= 7,
		chroma_log2_denom <= 7,
	ensures
		final(r).wf(),
		res matches Ok(v) ==> v.len() == count,
))]
fn weights(
	r: &mut BitReader,
	count: u8,
	luma_log2_denom: u8,
	chroma_log2_denom: u8,
	chroma: bool,
) -> Result<Vec<Weight>, Error> {
	let mut out: Vec<Weight> = Vec::new();
	let mut i: u8 = 0;
	#[cfg_attr(verus_keep_ghost, verus_spec(
		invariant
			r.wf(),
			luma_log2_denom <= 7,
			chroma_log2_denom <= 7,
			i <= count,
			out.len() == i,
		decreases count - i,
	))]
	while i < count {
		out.push(weight(r, luma_log2_denom, chroma_log2_denom, chroma)?);
		i += 1;
	}
	Ok(out)
}

/// Reads `pred_weight_table()` (7.3.3.2), whose chroma weights are absent without `chroma`.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(res =>
	requires
		old(r).wf(),
	ensures
		final(r).wf(),
		res matches Ok(t) ==> t.l0.len() == l0 && t.l1.len() <= l1,
))]
fn weight_table(r: &mut BitReader, l0: u8, l1: u8, chroma: bool) -> Result<WeightTable, Error> {
	let luma_log2_denom = r.read_ue_max(7)? as u8;
	let chroma_log2_denom = if chroma { r.read_ue_max(7)? as u8 } else { 0 };
	let l0 = weights(r, l0, luma_log2_denom, chroma_log2_denom, chroma)?;
	let l1 = weights(r, l1, luma_log2_denom, chroma_log2_denom, chroma)?;
	Ok(WeightTable {
		luma_log2_denom,
		chroma_log2_denom,
		l0,
		l1,
	})
}

/// Reads `dec_ref_pic_marking()` (7.3.3.3) of a frame, or of a field when `field`.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(res =>
	requires
		old(r).wf(),
	ensures
		final(r).wf(),
		res matches Ok(Marking::Adaptive(ops)) ==> ops.len() <= 4 * max_num_ref_frames + 3,
))]
fn marking(r: &mut BitReader, idr: bool, max_num_ref_frames: u8, field: bool) -> Result<Marking, Error> {
	if idr {
		let no_output_of_prior_pics = r.flag()?;
		return Ok(Marking::Idr(no_output_of_prior_pics, r.flag()?));
	}
	if !r.flag()? {
		return Ok(Marking::Sliding);
	}
	// Operations 1 to 3 each act on a reference frame, or field in a field, which only 1 and 2
	// can do twice (after 3 made it long-term), and 4 to 6 once each, so more is redundant.
	let refs = max_num_ref_frames as usize;
	let max_ops = if field { 4 * refs + 3 } else { 2 * refs + 3 };
	let mut ops: Vec<Mmco> = Vec::new();
	// Operations seen, as bits 1 to 6.
	let mut seen: u8 = 0;
	#[cfg_attr(verus_keep_ghost, verus_spec(
		invariant
			r.wf(),
			max_ops <= 4 * max_num_ref_frames + 3,
			ops.len() <= max_ops,
		decreases max_ops - ops.len(),
	))]
	loop {
		let op = r.read_ue_max(6)?;
		if op == 0 {
			return Ok(Marking::Adaptive(ops));
		}
		if ops.len() == max_ops {
			return Err(Error::Range);
		}
		let bit = 1u8 << op;
		// 4, 5, and 6 at most once each; 5 never beside 1 to 3, nor after 6 (7.4.3.3).
		if (op >= 4 && seen & bit != 0) || (op == 5 && seen & 0b0100_1110 != 0) || (op <= 3 && seen & 0b0010_0000 != 0)
		{
			return Err(Error::Range);
		}
		seen |= bit;
		let mmco = match op {
			1 => Mmco::ForgetShort(r.read_ue()?),
			2 => Mmco::ForgetLong(r.read_ue()?),
			3 => {
				let difference = r.read_ue()?;
				Mmco::ShortToLong(difference, long_term_frame_idx(r, max_num_ref_frames)?)
			}
			4 => Mmco::MaxLong(r.read_ue_max(max_num_ref_frames as u32)?),
			5 => Mmco::ForgetAll,
			_ => Mmco::CurrentToLong(long_term_frame_idx(r, max_num_ref_frames)?),
		};
		ops.push(mmco);
	}
}

/// Reads a `long_term_frame_idx`, which must be below `max_num_ref_frames` (7.4.3.3).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(res =>
	requires
		old(r).wf(),
	ensures
		final(r).wf(),
))]
fn long_term_frame_idx(r: &mut BitReader, max_num_ref_frames: u8) -> Result<u32, Error> {
	let idx = r.read_ue()?;
	if idx >= max_num_ref_frames as u32 {
		return Err(Error::Range);
	}
	Ok(idx)
}
