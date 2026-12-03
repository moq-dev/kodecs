use crate::Result;
use crate::bits::{BitReader, ensure, ue_max};
use crate::ptl::MAX_SUB_LAYERS;

/// One CPB specification of `sub_layer_hrd_parameters` (E.2.3).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CpbSpec {
	/// `bit_rate_value_minus1[i]`.
	pub bit_rate_value_minus1: u32,
	/// `cpb_size_value_minus1[i]`.
	pub cpb_size_value_minus1: u32,
	/// `cpb_size_du_value_minus1[i]`, 0 without sub-picture parameters.
	pub cpb_size_du_value_minus1: u32,
	/// `bit_rate_du_value_minus1[i]`, 0 without sub-picture parameters.
	pub bit_rate_du_value_minus1: u32,
	/// `cbr_flag[i]`.
	pub cbr_flag: bool,
}

/// The parameters `hrd_parameters` (E.2.2) gives one temporal sub-layer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SubLayerHrd {
	/// `fixed_pic_rate_general_flag[i]`.
	pub fixed_pic_rate_general_flag: bool,
	/// `fixed_pic_rate_within_cvs_flag[i]`, inferred set when `fixed_pic_rate_general_flag` is.
	pub fixed_pic_rate_within_cvs_flag: bool,
	/// `elemental_duration_in_tc_minus1[i]`, present with a fixed picture rate within the CVS.
	pub elemental_duration_in_tc_minus1: u32,
	/// `low_delay_hrd_flag[i]`.
	pub low_delay_hrd_flag: bool,
	/// `cpb_cnt_minus1[i]`.
	pub cpb_cnt_minus1: u8,
	/// The NAL HRD's CPB specifications, empty without NAL HRD parameters.
	pub nal: Vec<CpbSpec>,
	/// The VCL HRD's CPB specifications, empty without VCL HRD parameters.
	pub vcl: Vec<CpbSpec>,
}

/// `hrd_parameters` (E.2.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hrd {
	/// `nal_hrd_parameters_present_flag`.
	pub nal_hrd_parameters_present_flag: bool,
	/// `vcl_hrd_parameters_present_flag`.
	pub vcl_hrd_parameters_present_flag: bool,
	/// `sub_pic_hrd_params_present_flag`.
	pub sub_pic_hrd_params_present_flag: bool,
	/// `tick_divisor_minus2`.
	pub tick_divisor_minus2: u8,
	/// `du_cpb_removal_delay_increment_length_minus1`.
	pub du_cpb_removal_delay_increment_length_minus1: u8,
	/// `sub_pic_cpb_params_in_pic_timing_sei_flag`.
	pub sub_pic_cpb_params_in_pic_timing_sei_flag: bool,
	/// `dpb_output_delay_du_length_minus1`.
	pub dpb_output_delay_du_length_minus1: u8,
	/// `bit_rate_scale`.
	pub bit_rate_scale: u8,
	/// `cpb_size_scale`.
	pub cpb_size_scale: u8,
	/// `cpb_size_du_scale`.
	pub cpb_size_du_scale: u8,
	/// `initial_cpb_removal_delay_length_minus1`.
	pub initial_cpb_removal_delay_length_minus1: u8,
	/// `au_cpb_removal_delay_length_minus1`.
	pub au_cpb_removal_delay_length_minus1: u8,
	/// `dpb_output_delay_length_minus1`.
	pub dpb_output_delay_length_minus1: u8,
	/// The parameters of each sub-layer, the lowest first.
	pub sub_layers: Vec<SubLayerHrd>,
}

impl Default for Hrd {
	/// The values E.3.2 infers for fields a structure without common information leaves out.
	fn default() -> Self {
		Self {
			nal_hrd_parameters_present_flag: false,
			vcl_hrd_parameters_present_flag: false,
			sub_pic_hrd_params_present_flag: false,
			tick_divisor_minus2: 0,
			du_cpb_removal_delay_increment_length_minus1: 0,
			sub_pic_cpb_params_in_pic_timing_sei_flag: false,
			dpb_output_delay_du_length_minus1: 23,
			bit_rate_scale: 0,
			cpb_size_scale: 0,
			cpb_size_du_scale: 0,
			initial_cpb_removal_delay_length_minus1: 23,
			au_cpb_removal_delay_length_minus1: 23,
			dpb_output_delay_length_minus1: 23,
			sub_layers: Vec::new(),
		}
	}
}

impl Hrd {
	/// Reads `hrd_parameters(common_inf_present_flag, max_sub_layers_minus1)`. Without common
	/// information it starts from `common`, the structure it inherits those fields from.
	/// Reads `hrd_parameters`, refusing values outside the specification's ranges when `check`
	/// is set; otherwise only the bounds that size the syntax apply.
	pub(crate) fn read(
		r: &mut BitReader,
		common: Option<&Hrd>,
		max_sub_layers_minus1: u8,
		check: bool,
	) -> Result<Self> {
		let mut hrd = Hrd::default();
		match common {
			Some(common) => {
				hrd = Hrd {
					sub_layers: Vec::new(),
					..common.clone()
				}
			}
			None => {
				hrd.nal_hrd_parameters_present_flag = r.read_bit()?;
				hrd.vcl_hrd_parameters_present_flag = r.read_bit()?;
				if hrd.nal_hrd_parameters_present_flag || hrd.vcl_hrd_parameters_present_flag {
					hrd.sub_pic_hrd_params_present_flag = r.read_bit()?;
					if hrd.sub_pic_hrd_params_present_flag {
						hrd.tick_divisor_minus2 = r.read_bits(8)?;
						hrd.du_cpb_removal_delay_increment_length_minus1 = r.read_bits(5)?;
						hrd.sub_pic_cpb_params_in_pic_timing_sei_flag = r.read_bit()?;
						hrd.dpb_output_delay_du_length_minus1 = r.read_bits(5)?;
					}
					hrd.bit_rate_scale = r.read_bits(4)?;
					hrd.cpb_size_scale = r.read_bits(4)?;
					if hrd.sub_pic_hrd_params_present_flag {
						hrd.cpb_size_du_scale = r.read_bits(4)?;
					}
					hrd.initial_cpb_removal_delay_length_minus1 = r.read_bits(5)?;
					hrd.au_cpb_removal_delay_length_minus1 = r.read_bits(5)?;
					hrd.dpb_output_delay_length_minus1 = r.read_bits(5)?;
				}
			}
		}

		ensure(
			usize::from(max_sub_layers_minus1) < MAX_SUB_LAYERS,
			"max_sub_layers_minus1",
		)?;
		for _ in 0..=max_sub_layers_minus1 {
			let mut layer = SubLayerHrd {
				fixed_pic_rate_general_flag: r.read_bit()?,
				..Default::default()
			};
			layer.fixed_pic_rate_within_cvs_flag = layer.fixed_pic_rate_general_flag || r.read_bit()?;
			if layer.fixed_pic_rate_within_cvs_flag {
				layer.elemental_duration_in_tc_minus1 = ue_max(r, 2047, check)?;
			} else {
				layer.low_delay_hrd_flag = r.read_bit()?;
			}
			if !layer.low_delay_hrd_flag {
				layer.cpb_cnt_minus1 = r.read_ue_max(31)?;
			}
			if hrd.nal_hrd_parameters_present_flag {
				layer.nal = Self::read_cpbs(r, layer.cpb_cnt_minus1, hrd.sub_pic_hrd_params_present_flag, check)?;
			}
			if hrd.vcl_hrd_parameters_present_flag {
				layer.vcl = Self::read_cpbs(r, layer.cpb_cnt_minus1, hrd.sub_pic_hrd_params_present_flag, check)?;
			}
			hrd.sub_layers.push(layer);
		}
		Ok(hrd)
	}

	/// `sub_layer_hrd_parameters` (E.2.3).
	fn read_cpbs(r: &mut BitReader, cpb_cnt_minus1: u8, sub_pic: bool, check: bool) -> Result<Vec<CpbSpec>> {
		// E.3.3 bounds every value to 2^32 - 2.
		const MAX: u32 = u32::MAX - 1;
		(0..=cpb_cnt_minus1)
			.map(|_| {
				let mut cpb = CpbSpec {
					bit_rate_value_minus1: ue_max(r, MAX, check)?,
					cpb_size_value_minus1: ue_max(r, MAX, check)?,
					..Default::default()
				};
				if sub_pic {
					cpb.cpb_size_du_value_minus1 = ue_max(r, MAX, check)?;
					cpb.bit_rate_du_value_minus1 = ue_max(r, MAX, check)?;
				}
				cpb.cbr_flag = r.read_bit()?;
				Ok(cpb)
			})
			.collect()
	}
}
