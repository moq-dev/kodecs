use crate::bits::BitReader;

use crate::Result;
use crate::bits::ensure;

/// The most temporal sub-layers a sequence holds (7.4.3.1).
pub(crate) const MAX_SUB_LAYERS: usize = 7;

/// A level of Table A.8, its value `general_level_idc`: 30 times the level number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
#[repr(u8)]
pub enum Level {
	/// Level 1.
	L1 = 30,
	/// Level 2.
	L2 = 60,
	/// Level 2.1.
	L2_1 = 63,
	/// Level 3.
	L3 = 90,
	/// Level 3.1.
	L3_1 = 93,
	/// Level 4.
	L4 = 120,
	/// Level 4.1.
	L4_1 = 123,
	/// Level 5.
	L5 = 150,
	/// Level 5.1.
	L5_1 = 153,
	/// Level 5.2.
	L5_2 = 156,
	/// Level 6.
	L6 = 180,
	/// Level 6.1.
	L6_1 = 183,
	/// Level 6.2.
	L6_2 = 186,
}

impl TryFrom<u8> for Level {
	type Error = u8;

	/// The level `general_level_idc` names, or the value itself when Table A.8 lacks it.
	fn try_from(value: u8) -> std::result::Result<Self, u8> {
		Ok(match value {
			30 => Self::L1,
			60 => Self::L2,
			63 => Self::L2_1,
			90 => Self::L3,
			93 => Self::L3_1,
			120 => Self::L4,
			123 => Self::L4_1,
			150 => Self::L5,
			153 => Self::L5_1,
			156 => Self::L5_2,
			180 => Self::L6,
			183 => Self::L6_1,
			186 => Self::L6_2,
			other => return Err(other),
		})
	}
}

impl Level {
	/// `MaxLumaPs` (Table A.8): the most luma samples a picture holds.
	pub fn max_luma_ps(self) -> u32 {
		match self {
			Self::L1 => 36_864,
			Self::L2 => 122_880,
			Self::L2_1 => 245_760,
			Self::L3 => 552_960,
			Self::L3_1 => 983_040,
			Self::L4 | Self::L4_1 => 2_228_224,
			Self::L5 | Self::L5_1 | Self::L5_2 => 8_912_896,
			Self::L6 | Self::L6_1 | Self::L6_2 => 35_651_584,
		}
	}
}

/// A profile of Annex A, its value `general_profile_idc`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
#[repr(u8)]
pub enum Profile {
	/// Main.
	Main = 1,
	/// Main 10.
	Main10 = 2,
	/// Main Still Picture.
	MainStill = 3,
	/// The format range extensions profiles.
	RangeExtensions = 4,
	/// The high throughput profiles.
	HighThroughput = 5,
	/// Multiview Main.
	MultiviewMain = 6,
	/// The scalable profiles.
	ScalableMain = 7,
	/// 3D Main.
	ThreeDMain = 8,
	/// The screen content coding profiles.
	ScreenContentCoding = 9,
	/// The scalable format range extensions profiles.
	ScalableRangeExtensions = 10,
	/// The high throughput screen content coding profiles.
	HighThroughputScreenContentCoding = 11,
}

impl TryFrom<u8> for Profile {
	type Error = u8;

	/// The profile `general_profile_idc` names, or the value itself when Annex A lacks it.
	fn try_from(value: u8) -> std::result::Result<Self, u8> {
		Ok(match value {
			1 => Self::Main,
			2 => Self::Main10,
			3 => Self::MainStill,
			4 => Self::RangeExtensions,
			5 => Self::HighThroughput,
			6 => Self::MultiviewMain,
			7 => Self::ScalableMain,
			8 => Self::ThreeDMain,
			9 => Self::ScreenContentCoding,
			10 => Self::ScalableRangeExtensions,
			11 => Self::HighThroughputScreenContentCoding,
			other => return Err(other),
		})
	}
}

/// The profile fields `profile_tier_level` (7.3.3) carries for the sequence or one sub-layer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProfileInfo {
	/// `general_profile_space`.
	pub profile_space: u8,
	/// `general_tier_flag`: the High tier when set.
	pub tier_flag: bool,
	/// `general_profile_idc`.
	pub profile_idc: u8,
	/// `general_profile_compatibility_flag[j]`.
	pub profile_compatibility_flag: [bool; 32],
	/// All 48 constraint bits in bitstream order, including reserved bits.
	pub constraint_indicator_flags: [u8; 6],
	/// `general_progressive_source_flag`.
	pub progressive_source_flag: bool,
	/// `general_interlaced_source_flag`.
	pub interlaced_source_flag: bool,
	/// `general_non_packed_constraint_flag`.
	pub non_packed_constraint_flag: bool,
	/// `general_frame_only_constraint_flag`.
	pub frame_only_constraint_flag: bool,
	/// `general_max_12bit_constraint_flag`.
	pub max_12bit_constraint_flag: bool,
	/// `general_max_10bit_constraint_flag`.
	pub max_10bit_constraint_flag: bool,
	/// `general_max_8bit_constraint_flag`.
	pub max_8bit_constraint_flag: bool,
	/// `general_max_422chroma_constraint_flag`.
	pub max_422chroma_constraint_flag: bool,
	/// `general_max_420chroma_constraint_flag`.
	pub max_420chroma_constraint_flag: bool,
	/// `general_max_monochrome_constraint_flag`.
	pub max_monochrome_constraint_flag: bool,
	/// `general_intra_constraint_flag`.
	pub intra_constraint_flag: bool,
	/// `general_one_picture_only_constraint_flag`.
	pub one_picture_only_constraint_flag: bool,
	/// `general_lower_bit_rate_constraint_flag`.
	pub lower_bit_rate_constraint_flag: bool,
	/// `general_max_14bit_constraint_flag`.
	pub max_14bit_constraint_flag: bool,
	/// `general_inbld_flag`.
	pub inbld_flag: bool,
}

impl ProfileInfo {
	/// Whether the profile is `idc`, by `profile_idc` or a compatibility flag.
	pub(crate) fn is(&self, idc: &[usize]) -> bool {
		idc.iter()
			.any(|&idc| usize::from(self.profile_idc) == idc || self.profile_compatibility_flag[idc])
	}

	/// The compatibility flags as the 32 bits the bitstream carries, flag 0 the high bit.
	pub fn profile_compatibility_flags(&self) -> u32 {
		(self.profile_compatibility_flag.iter()).fold(0, |bits, &flag| bits << 1 | u32::from(flag))
	}

	/// Reads the 88 bits of profile fields (7.3.3).
	fn read(r: &mut BitReader) -> Result<Self> {
		let mut info = Self {
			profile_space: r.read_bits(2)?,
			tier_flag: r.read_bit()?,
			profile_idc: r.read_bits(5)?,
			..Default::default()
		};
		for flag in &mut info.profile_compatibility_flag {
			*flag = r.read_bit()?;
		}
		for byte in &mut info.constraint_indicator_flags {
			*byte = r.read_bits(8)?;
		}
		let [first, second, _, _, _, last] = info.constraint_indicator_flags;
		info.progressive_source_flag = first & 0x80 != 0;
		info.interlaced_source_flag = first & 0x40 != 0;
		info.non_packed_constraint_flag = first & 0x20 != 0;
		info.frame_only_constraint_flag = first & 0x10 != 0;

		// Only interpret bits defined by this profile, retaining all reserved bits above.
		if info.is(&[4, 5, 6, 7, 8, 9, 10, 11]) {
			info.max_12bit_constraint_flag = first & 0x08 != 0;
			info.max_10bit_constraint_flag = first & 0x04 != 0;
			info.max_8bit_constraint_flag = first & 0x02 != 0;
			info.max_422chroma_constraint_flag = first & 0x01 != 0;
			info.max_420chroma_constraint_flag = second & 0x80 != 0;
			info.max_monochrome_constraint_flag = second & 0x40 != 0;
			info.intra_constraint_flag = second & 0x20 != 0;
			info.one_picture_only_constraint_flag = second & 0x10 != 0;
			info.lower_bit_rate_constraint_flag = second & 0x08 != 0;
			info.max_14bit_constraint_flag = info.is(&[5, 9, 10, 11]) && second & 0x04 != 0;
		} else if info.is(&[2]) {
			info.one_picture_only_constraint_flag = second & 0x10 != 0;
		}
		info.inbld_flag = info.is(&[1, 2, 3, 4, 5, 9, 11]) && last & 1 != 0;
		Ok(info)
	}
}

/// `profile_tier_level` (7.3.3).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProfileTierLevel {
	/// The general profile, tier, and constraint flags.
	pub general: ProfileInfo,
	/// `general_level_idc`: 30 times the level number, see [`ProfileTierLevel::level`].
	pub general_level_idc: u8,
	/// `sub_layer_profile_present_flag[i]` for each sub-layer below the highest.
	pub sub_layer_profile_present_flag: [bool; MAX_SUB_LAYERS - 1],
	/// `sub_layer_level_present_flag[i]` for each sub-layer below the highest.
	pub sub_layer_level_present_flag: [bool; MAX_SUB_LAYERS - 1],
	/// The profile fields of each sub-layer that has them.
	pub sub_layer: [ProfileInfo; MAX_SUB_LAYERS - 1],
	/// `sub_layer_level_idc[i]` of each sub-layer that has one.
	pub sub_layer_level_idc: [u8; MAX_SUB_LAYERS - 1],
}

impl ProfileTierLevel {
	/// The level `general_level_idc` names, `None` for a value Table A.8 lacks.
	pub fn level(&self) -> Option<Level> {
		Level::try_from(self.general_level_idc).ok()
	}

	/// Reads `profile_tier_level(1, max_sub_layers_minus1)`; callers bound the sub-layers to 7.
	pub(crate) fn read(r: &mut BitReader, max_sub_layers_minus1: u8) -> Result<Self> {
		ensure(
			usize::from(max_sub_layers_minus1) < MAX_SUB_LAYERS,
			"max_sub_layers_minus1",
		)?;
		let sub_layers = usize::from(max_sub_layers_minus1);
		let mut ptl = Self {
			general: ProfileInfo::read(r)?,
			general_level_idc: r.read_bits(8)?,
			..Default::default()
		};

		for i in 0..sub_layers {
			ptl.sub_layer_profile_present_flag[i] = r.read_bit()?;
			ptl.sub_layer_level_present_flag[i] = r.read_bit()?;
		}
		if sub_layers > 0 {
			// reserved_zero_2bits up to eight sub-layers.
			r.skip_bits(2 * (8 - sub_layers))?;
		}
		for i in 0..sub_layers {
			if ptl.sub_layer_profile_present_flag[i] {
				ptl.sub_layer[i] = ProfileInfo::read(r)?;
			}
			if ptl.sub_layer_level_present_flag[i] {
				ptl.sub_layer_level_idc[i] = r.read_bits(8)?;
			}
		}
		Ok(ptl)
	}
}
