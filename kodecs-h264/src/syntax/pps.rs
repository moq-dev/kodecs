//! The picture parameter set (7.3.2.2).

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

use super::bits::{BitReader, Error};
use super::scaling::{self, Matrix};
use super::sps::Sps;

/// A picture parameter set, without slice groups (7.3.2.2).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pps {
	/// `pic_parameter_set_id`.
	pub id: u8,
	/// `seq_parameter_set_id`, up to 31.
	pub sps_id: u8,
	/// `entropy_coding_mode_flag`: CABAC rather than CAVLC.
	pub entropy_coding_mode: bool,
	/// `bottom_field_pic_order_in_frame_present_flag`.
	pub bottom_field_pic_order_in_frame_present: bool,
	/// `num_ref_idx_l0_default_active_minus1 + 1`, in 1..=32.
	pub num_ref_idx_l0_default_active: u8,
	/// `num_ref_idx_l1_default_active_minus1 + 1`, in 1..=32.
	pub num_ref_idx_l1_default_active: u8,
	/// `weighted_pred_flag`.
	pub weighted_pred: bool,
	/// `weighted_bipred_idc`, up to 2.
	pub weighted_bipred_idc: u8,
	/// `pic_init_qp_minus26 + 26`, in `-QpBdOffsetY..=51`: -36 to 51 at 14 bits.
	pub pic_init_qp: i32,
	/// `pic_init_qs_minus26 + 26`, in 0..=51.
	pub pic_init_qs: i32,
	/// `chroma_qp_index_offset`, in -12..=12.
	pub chroma_qp_index_offset: i32,
	/// `deblocking_filter_control_present_flag`.
	pub deblocking_filter_control_present: bool,
	/// `constrained_intra_pred_flag`.
	pub constrained_intra_pred: bool,
	/// `redundant_pic_cnt_present_flag`.
	pub redundant_pic_cnt_present: bool,
	/// `transform_8x8_mode_flag`.
	pub transform_8x8_mode: bool,
	/// The scaling lists after fall-back rule B, when the PPS carries any.
	pub scaling: Option<Matrix>,
	/// `second_chroma_qp_index_offset`, in -12..=12: `chroma_qp_index_offset` when absent.
	pub second_chroma_qp_index_offset: i32,
}

#[cfg(verus_keep_ghost)]
verus! {
impl Pps {
	/// What the parser guarantees.
	pub open spec fn wf(&self) -> bool {
		&&& self.sps_id <= 31
		&&& 1 <= self.num_ref_idx_l0_default_active <= 32
		&&& 1 <= self.num_ref_idx_l1_default_active <= 32
		&&& self.weighted_bipred_idc <= 2
		&&& -36 <= self.pic_init_qp <= 51
		&&& 0 <= self.pic_init_qs <= 51
		&&& -12 <= self.chroma_qp_index_offset <= 12
		&&& -12 <= self.second_chroma_qp_index_offset <= 12
		&&& self.scaling matches Some(m) ==> m.wf()
	}
}
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Pps {
	/// Reads the PPS id, to find the SPS a PPS needs before parsing the rest.
	#[cfg_attr(verus_keep_ghost, verus_spec(res =>
		ensures
			res matches Ok((_, sps_id)) ==> sps_id <= 31,
	))]
	pub fn ids(rbsp: &[u8]) -> Result<(u8, u8), Error> {
		let mut reader = BitReader::rbsp(rbsp, false)?;
		let id = reader.read_ue_max(255)? as u8;
		let sps_id = reader.read_ue_max(31)? as u8;
		Ok((id, sps_id))
	}

	/// Parses a PPS RBSP against the SPS it names.
	#[cfg_attr(verus_keep_ghost, verus_spec(res =>
		requires
			sps.wf(),
		ensures
			res matches Ok(pps) ==> pps.wf() && pps.sps_id == sps.id,
	))]
	pub(super) fn parse(rbsp: &[u8], sps: &Sps) -> Result<Pps, Error> {
		let mut reader = BitReader::rbsp(rbsp, false)?;
		let r = &mut reader;
		let id = r.read_ue_max(255)? as u8;
		let sps_id = r.read_ue_max(31)? as u8;
		if sps_id != sps.id {
			return Err(Error::Missing);
		}
		let entropy_coding_mode = r.flag()?;
		let bottom_field_pic_order_in_frame_present = r.flag()?;
		if r.read_ue_max(7)? != 0 {
			// num_slice_groups_minus1: flexible macroblock ordering is out of scope.
			return Err(Error::Unsupported);
		}
		let num_ref_idx_l0_default_active = (r.read_ue_max(31)? + 1) as u8;
		let num_ref_idx_l1_default_active = (r.read_ue_max(31)? + 1) as u8;
		let weighted_pred = r.flag()?;
		let weighted_bipred_idc = r.read_bits(2)? as u8;
		if weighted_bipred_idc > 2 {
			return Err(Error::Range);
		}
		// pic_init_qp_minus26 is in -(26 + QpBdOffsetY)..=25 and pic_init_qs_minus26 in -26..=25.
		let qp_bd_offset = 6 * (sps.bit_depth_luma as i32 - 8);
		let pic_init_qp = r.read_se_bounded(-26 - qp_bd_offset, 25)? + 26;
		let pic_init_qs = r.read_se_bounded(-26, 25)? + 26;
		let chroma_qp_index_offset = r.read_se_bounded(-12, 12)?;
		let deblocking_filter_control_present = r.flag()?;
		let constrained_intra_pred = r.flag()?;
		let redundant_pic_cnt_present = r.flag()?;

		let mut transform_8x8_mode = false;
		let mut scaling = None;
		let mut second_chroma_qp_index_offset = chroma_qp_index_offset;
		if r.more_data() {
			transform_8x8_mode = r.flag()?;
			if r.flag()? {
				// 4:4:4 brings four 8x8 chroma lists.
				let chroma_444 = sps.chroma_format_idc == 3;
				let count = match (transform_8x8_mode, chroma_444) {
					(false, _) => 6,
					(true, false) => 8,
					(true, true) => 12,
				};
				// Fall-back rule B, onto the SPS's lists, only when the SPS has them; rule A
				// otherwise (7.4.2.2).
				scaling = Some(scaling::parse(r, count, chroma_444, sps.scaling.as_ref())?);
			}
			second_chroma_qp_index_offset = r.read_se_bounded(-12, 12)?;
		}
		if r.more_data() {
			return Err(Error::Range);
		}

		Ok(Pps {
			id,
			sps_id,
			entropy_coding_mode,
			bottom_field_pic_order_in_frame_present,
			num_ref_idx_l0_default_active,
			num_ref_idx_l1_default_active,
			weighted_pred,
			weighted_bipred_idc,
			pic_init_qp,
			pic_init_qs,
			chroma_qp_index_offset,
			deblocking_filter_control_present,
			constrained_intra_pred,
			redundant_pic_cnt_present,
			transform_8x8_mode,
			scaling,
			second_chroma_qp_index_offset,
		})
	}
}
