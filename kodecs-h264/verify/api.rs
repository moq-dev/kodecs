//! Proof-only declarations for the generated Rattle API.
//!
//! The native proof crate imports the handwritten Rust wrappers directly. The generated runtime
//! is deliberately private to the normal crate, so verification supplies these declarations with
//! the same public shapes and treats each generated operation as an external body.

#![allow(dead_code)]

use vstd::prelude::verus;

verus! {
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Error {
	Eof,
	NoStopBit,
	Golomb,
	Range,
	Budget,
	Level,
	Unsupported,
	Missing,
	Reference,
	Incomplete,
	Order,
	MaxLevel,
	NoStartCode,
	SecondPicture,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NaluType {
	Slice,
	SliceDpa,
	SliceDpb,
	SliceDpc,
	SliceIdr,
	Sei,
	Sps,
	Pps,
	AuDelimiter,
	SeqEnd,
	StreamEnd,
	FillerData,
	SpsExt,
	PrefixUnit,
	SubsetSps,
	DepthSps,
	SliceAux,
	SliceExt,
	SliceDepth,
	Reserved(u8),
	Unspecified(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NaluHeader {
	pub ref_idc: u8,
	pub type_: NaluType,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Nalu<'a> {
	pub header: NaluHeader,
	pub payload: &'a [u8],
	pub raw: &'a [u8],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Limits {
	pub max_fs: u32,
	pub max_dpb_mbs: u32,
	pub max_nal_bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Profile {
	Baseline,
	Main,
	Extended,
	High,
	High10,
	High422P,
	High444P,
	Cavlc444Intra,
	ScalableBaseline,
	ScalableHigh,
	MultiviewHigh,
	StereoHigh,
	MfcHigh,
	MfcDepthHigh,
	MultiviewDepthHigh,
	EnhancedMultiviewDepthHigh,
	Unknown(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Level {
	L1B,
	L1,
	L1_1,
	L1_2,
	L1_3,
	L2,
	L2_1,
	L2_2,
	L3,
	L3_1,
	L3_2,
	L4,
	L4_1,
	L4_2,
	L5,
	L5_1,
	L5_2,
	L6,
	L6_1,
	L6_2,
	Unknown(u8),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PicOrderCnt {
	Lsb { log2_max_lsb: u8 },
	Cycle {
		delta_always_zero: bool,
		offset_for_non_ref_pic: i32,
		offset_for_top_to_bottom_field: i32,
		offset_for_ref_frame: Vec<i32>,
	},
	Decode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Crop {
	pub left: u32,
	pub right: u32,
	pub top: u32,
	pub bottom: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Cpb {
	pub bit_rate_value_minus1: u32,
	pub cpb_size_value_minus1: u32,
	pub cbr: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Hrd {
	pub bit_rate_scale: u8,
	pub cpb_size_scale: u8,
	pub cpbs: Vec<Cpb>,
	pub initial_cpb_removal_delay_length_minus1: u8,
	pub cpb_removal_delay_length_minus1: u8,
	pub dpb_output_delay_length_minus1: u8,
	pub time_offset_length: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Colour {
	pub primaries: u8,
	pub transfer: u8,
	pub matrix: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VideoSignal {
	pub video_format: u8,
	pub full_range: bool,
	pub colour: Option<Colour>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AspectRatio {
	pub idc: u8,
	pub sar_width: u16,
	pub sar_height: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Timing {
	pub num_units_in_tick: u32,
	pub time_scale: u32,
	pub fixed_frame_rate: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Restriction {
	pub motion_vectors_over_pic_boundaries: bool,
	pub max_bytes_per_pic_denom: u8,
	pub max_bits_per_mb_denom: u8,
	pub log2_max_mv_length_horizontal: u8,
	pub log2_max_mv_length_vertical: u8,
	pub max_num_reorder_frames: u8,
	pub max_dec_frame_buffering: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Vui {
	pub aspect_ratio: Option<AspectRatio>,
	pub overscan_appropriate: Option<bool>,
	pub video_signal: Option<VideoSignal>,
	pub chroma_loc: Option<[u8; 2]>,
	pub timing: Option<Timing>,
	pub nal_hrd: Option<Hrd>,
	pub vcl_hrd: Option<Hrd>,
	pub low_delay_hrd: bool,
	pub pic_struct_present: bool,
	pub restriction: Option<Restriction>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Matrix {
	pub lists_4x4: Vec<u8>,
	pub lists_8x8: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Sps {
	pub profile: Profile,
	pub constraint_flags: u8,
	pub level: Level,
	pub limits: Limits,
	pub id: u8,
	pub chroma_format_idc: u8,
	pub separate_colour_plane: bool,
	pub bit_depth_luma: u8,
	pub bit_depth_chroma: u8,
	pub transform_bypass: bool,
	pub scaling: Option<Matrix>,
	pub log2_max_frame_num: u8,
	pub pic_order_cnt: PicOrderCnt,
	pub max_num_ref_frames: u8,
	pub gaps_in_frame_num_allowed: bool,
	pub width_mbs: u32,
	pub height_mbs: u32,
	pub frame_mbs_only: bool,
	pub mb_adaptive_frame_field: bool,
	pub direct_8x8_inference: bool,
	pub crop: Option<Crop>,
	pub vui: Option<Vui>,
	pub max_dpb_frames: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SpsMetadata {
	pub profile: Profile,
	pub constraint_flags: u8,
	pub level: Level,
	pub id: u8,
	pub width: u32,
	pub height: u32,
	pub frame_mbs_only: bool,
	pub log2_max_frame_num: u8,
	pub pic_order_cnt: PicOrderCnt,
	pub vui: Result<Option<Vui>, Error>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Pps {
	pub id: u8,
	pub sps_id: u8,
	pub entropy_coding_mode: bool,
	pub bottom_field_pic_order_in_frame_present: bool,
	pub num_ref_idx_l0_default_active: u8,
	pub num_ref_idx_l1_default_active: u8,
	pub weighted_pred: bool,
	pub weighted_bipred_idc: u8,
	pub pic_init_qp: i32,
	pub pic_init_qs: i32,
	pub chroma_qp_index_offset: i32,
	pub deblocking_filter_control_present: bool,
	pub constrained_intra_pred: bool,
	pub redundant_pic_cnt_present: bool,
	pub transform_8x8_mode: bool,
	pub scaling: Option<Matrix>,
	pub second_chroma_qp_index_offset: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Modification {
	pub idc: u8,
	pub value: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Weight {
	pub luma_weight: i32,
	pub luma_offset: i32,
	pub chroma_weight: [i32; 2],
	pub chroma_offset: [i32; 2],
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WeightTable {
	pub luma_log2_denom: u8,
	pub chroma_log2_denom: u8,
	pub l0: Vec<Weight>,
	pub l1: Vec<Weight>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mmco {
	ForgetShort(u32),
	ForgetLong(u32),
	ShortToLong(u32, u32),
	MaxLong(u32),
	ForgetAll,
	CurrentToLong(u32),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Marking {
	Idr(bool, bool),
	Sliding,
	Adaptive(Vec<Mmco>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SliceType {
	P,
	B,
	I,
	Sp,
	Si,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SliceHeader {
	pub header_bit_size: usize,
	pub first_mb_in_slice: u32,
	pub slice_type_raw: u8,
	pub slice_type: SliceType,
	pub pps_id: u8,
	pub colour_plane_id: u8,
	pub frame_num: u32,
	pub field_pic: bool,
	pub bottom_field: bool,
	pub idr_pic_id: Option<u32>,
	pub pic_order_cnt_lsb: u32,
	pub delta_pic_order_cnt_bottom: i32,
	pub delta_pic_order_cnt: [i32; 2],
	pub redundant_pic_cnt: u8,
	pub direct_spatial_mv_pred: bool,
	pub num_ref_idx_l0_active: u8,
	pub num_ref_idx_l1_active: u8,
	pub modification_l0: Option<Vec<Modification>>,
	pub modification_l1: Option<Vec<Modification>>,
	pub weights: Option<WeightTable>,
	pub marking: Option<Marking>,
	pub cabac_init_idc: u8,
	pub slice_qp: i32,
	pub sp_for_switch: bool,
	pub slice_qs: i32,
	pub disable_deblocking_filter_idc: u8,
	pub slice_alpha_c0_offset_div2: i32,
	pub slice_beta_offset_div2: i32,
}

#[verifier::allow(autoderive_clone_without_spec)]
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Unit<'a> {
	Sps { sps: Sps, raw: &'a [u8] },
	Pps { pps: Pps, raw: &'a [u8] },
	Slice { nal: NaluHeader, header: SliceHeader, sps: Sps, pps: Pps, raw: &'a [u8] },
	Unsupported { nal: NaluHeader, raw: &'a [u8] },
	Other { nal: NaluHeader, raw: &'a [u8] },
}

#[derive(Debug)]
pub struct Parser;

#[derive(Clone, Copy, Debug)]
pub struct Reader<'a>(core::marker::PhantomData<&'a [u8]>);

#[verifier::external_body]
fn external<T>() -> T {
	panic!("proof-only generated API")
}

#[verifier::external_body]
pub fn split_annex_b<'a>(_: &'a [u8], _: usize) -> Result<Option<(&'a [u8], &'a [u8])>, Error> {
	external()
}

#[verifier::external_body]
pub fn unescape(_: &[u8], _: usize) -> Result<Vec<u8>, Error> {
	external()
}

#[verifier::external_body]
pub fn unescape_prefix(_: &[u8]) -> (Vec<u8>, bool) {
	external()
}

#[verifier::external_body]
pub fn escape(_: &[u8], _: &mut Vec<u8>) {}

impl<'a> Reader<'a> {
	#[verifier::external_body]
	pub fn new(_: &'a [u8]) -> Result<Self, Error> {
		external()
	}
	#[verifier::external_body]
	pub fn before_stop(_: &'a [u8]) -> Result<Self, Error> {
		external()
	}
	#[verifier::external_body]
	pub fn flag(&mut self) -> Result<bool, Error> {
		external()
	}
	#[verifier::external_body]
	pub fn peek16(&self) -> u32 {
		external()
	}
	#[verifier::external_body]
	pub fn bits(&mut self, _: u32) -> Result<u32, Error> {
		external()
	}
	#[verifier::external_body]
	pub fn code(&mut self) -> Result<u32, Error> {
		external()
	}
	#[verifier::external_body]
	pub fn upto(&mut self, _: u32) -> Result<u32, Error> {
		external()
	}
	#[verifier::external_body]
	pub fn position(&self) -> u32 {
		external()
	}
	#[verifier::external_body]
	pub fn has_bits(&self) -> bool {
		external()
	}
	#[verifier::external_body]
	pub fn is_aligned(&self) -> bool {
		external()
	}
	#[verifier::external_body]
	pub fn skip(&mut self, _: u32) -> Result<(), Error> {
		external()
	}
	#[verifier::external_body]
	pub fn signed_code(&mut self) -> Result<i32, Error> {
		external()
	}
	#[verifier::external_body]
	pub fn signed(&mut self, _: i32, _: i32) -> Result<i32, Error> {
		external()
	}
}

impl Profile {
	#[verifier::external_body]
	pub fn new(_: u8) -> Self {
		external()
	}
	#[verifier::external_body]
	pub fn value(self) -> u8 {
		external()
	}
}

impl Level {
	#[verifier::external_body]
	pub fn new(_: u8) -> Self {
		external()
	}
	#[verifier::external_body]
	pub fn value(self) -> u8 {
		external()
	}
	#[verifier::external_body]
	pub fn order(self) -> u16 {
		external()
	}
}

impl Limits {
	#[verifier::external_body]
	pub fn new(_: Profile, _: bool, _: Level) -> Result<Self, Error> {
		external()
	}
}

impl NaluType {
	#[verifier::external_body]
	pub fn new(_: u8) -> Self {
		external()
	}
	#[verifier::external_body]
	pub fn value(self) -> u8 {
		external()
	}
}

impl<'a> Nalu<'a> {
	#[verifier::external_body]
	pub fn new(_: &'a [u8], _: usize) -> Result<Self, Error> {
		external()
	}
}

impl Sps {
	#[verifier::external_body]
	pub fn parse(_: &[u8], _: usize) -> Result<Self, Error> {
		external()
	}
	#[verifier::external_body]
	pub fn effective_level(&self) -> Result<Level, Error> {
		external()
	}
	#[verifier::external_body]
	pub fn chroma_array_type(&self) -> u8 {
		external()
	}
	#[verifier::external_body]
	pub fn check_decoder_scope(&self) -> Result<(), Error> {
		external()
	}
}

impl SpsMetadata {
	#[verifier::external_body]
	pub fn parse(_: &[u8], _: usize) -> Result<Self, Error> {
		external()
	}
}

impl Pps {
	#[verifier::external_body]
	pub fn ids(_: &[u8]) -> Result<(u8, u8), Error> {
		external()
	}
}

impl SliceHeader {
	#[verifier::external_body]
	pub fn pps_id(_: &[u8]) -> Result<u8, Error> {
		external()
	}
}

impl SliceType {
	#[verifier::external_body]
	pub fn inter(self) -> bool {
		external()
	}
}

impl<'a> Parser {
	#[verifier::external_body]
	pub fn new(_: usize) -> Self {
		external()
	}
	#[verifier::external_body]
	pub fn copy(&self) -> Self {
		external()
	}
	#[verifier::external_body]
	pub fn max_nal_bytes(&self) -> usize {
		external()
	}
	#[verifier::external_body]
	pub fn sps(&self, _: u8) -> Option<Sps> {
		external()
	}
	#[verifier::external_body]
	pub fn pps(&self, _: u8) -> Option<Pps> {
		external()
	}
	#[verifier::external_body]
	pub fn next<'b>(&mut self, _: &'b [u8]) -> (Result<Option<Unit<'b>>, Error>, &'b [u8]) {
		external()
	}
	#[verifier::external_body]
	pub fn parse<'b>(&mut self, _: &'b [u8]) -> Result<Unit<'b>, Error> {
		external()
	}
	#[verifier::external_body]
	pub fn parse_unit_raw<'b>(&mut self, _: &'b [u8], _: usize) -> Result<Unit<'b>, Error> {
		external()
	}
	#[verifier::external_body]
	pub fn parse_slice(&mut self, _: &[u8], _: NaluHeader) -> Result<(SliceHeader, Sps, Pps), Error> {
		external()
	}
}
}
