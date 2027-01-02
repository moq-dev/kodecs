//! Typed builders for the proven H.265 hardware-encoder headers.

use std::fmt;
use std::num::NonZeroU32;

pub use crate::api::{Tools, WriteError};
use crate::{Pps, SliceHeader, SliceType, Sps, Vps, api};

/// A packed Annex-B header and the number of bits VA-API should consume.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedHeader(api::EncodedHeader);

impl EncodedHeader {
	/// The complete Annex-B NAL, including its four-byte start code.
	pub fn bytes(&self) -> &[u8] {
		&self.0.bytes
	}

	/// Takes ownership of the complete Annex-B NAL.
	pub fn into_bytes(self) -> Vec<u8> {
		self.0.bytes
	}

	/// The complete Annex-B length in bits, including the start code, emulation-prevention
	/// bytes, and RBSP trailing bits or slice header byte alignment.
	pub fn bit_length(&self) -> u32 {
		self.0.bit_length
	}
}

impl fmt::Display for WriteError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(match self {
			Self::Range => "H.265 header field is outside the supported range",
			Self::Dimensions => "invalid H.265 coded dimensions or crop",
			Self::OutOfMemory => "out of memory",
		})
	}
}

impl std::error::Error for WriteError {}

/// Builds the VPS used by the low-latency Main-profile writer.
#[derive(Clone, Copy)]
pub struct VpsBuilder(api::VpsBuilder);

impl fmt::Debug for VpsBuilder {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("VpsBuilder")
			.field("level_idc", &self.0.level_idc)
			.field("fps_num", &self.0.fps_num)
			.field("fps_den", &self.0.fps_den)
			.finish()
	}
}

impl VpsBuilder {
	pub fn new(level_idc: u8) -> Self {
		Self(api::VpsBuilder::new(level_idc))
	}

	/// Whole frames per second.
	pub fn framerate(self, framerate: NonZeroU32) -> Self {
		Self(self.0.framerate(framerate.get()))
	}

	/// Signal exactly `num / den` frames per second, preserving both clock fields.
	pub fn framerate_ratio(self, num: NonZeroU32, den: NonZeroU32) -> Self {
		Self(self.0.framerate_ratio(num.get(), den.get()))
	}

	pub fn build(self) -> Result<EncodedHeader, WriteError> {
		self.0.build().map(EncodedHeader)
	}

	/// Build the typed VPS without packing a NAL unit.
	pub fn syntax(self) -> Result<Vps, WriteError> {
		self.0.syntax()
	}
}

/// Builds the SPS and VUI used by the low-latency Main-profile writer.
#[derive(Clone, Copy)]
pub struct SpsBuilder(api::SpsBuilder);

impl fmt::Debug for SpsBuilder {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("SpsBuilder")
			.field("level_idc", &self.0.level_idc)
			.field("fps_num", &self.0.fps_num)
			.field("fps_den", &self.0.fps_den)
			.field("coded_width", &self.0.coded_width)
			.field("coded_height", &self.0.coded_height)
			.field("visible_width", &self.0.visible_width)
			.field("visible_height", &self.0.visible_height)
			.field("tools", &self.0.tools)
			.field("colour_primaries", &self.0.colour_primaries)
			.field("transfer_characteristics", &self.0.transfer_characteristics)
			.field("matrix_coeffs", &self.0.matrix_coeffs)
			.field("full_range", &self.0.full_range)
			.finish()
	}
}

impl SpsBuilder {
	pub fn new(level_idc: u8, tools: Tools) -> Self {
		Self(api::SpsBuilder::new(level_idc, tools))
	}

	/// Coded dimensions must be multiples of the minimum coding block size
	/// (`1 << tools.log2_min_cb`). The 4:2:0 crop must be even on each axis.
	pub fn resolution(self, coded_width: u32, coded_height: u32, visible_width: u32, visible_height: u32) -> Self {
		Self(
			self.0
				.resolution(coded_width, coded_height, visible_width, visible_height),
		)
	}

	/// Whole frames per second.
	pub fn framerate(self, framerate: NonZeroU32) -> Self {
		Self(self.0.framerate(framerate.get()))
	}

	/// Signal exactly `num / den` frames per second, preserving both clock fields.
	pub fn framerate_ratio(self, num: NonZeroU32, den: NonZeroU32) -> Self {
		Self(self.0.framerate_ratio(num.get(), den.get()))
	}

	pub fn colour(self, primaries: u8, transfer: u8, matrix: u8, full_range: bool) -> Self {
		Self(self.0.colour(primaries, transfer, matrix, full_range))
	}

	pub fn build(self) -> Result<EncodedHeader, WriteError> {
		self.0.build().map(EncodedHeader)
	}

	/// Build the typed SPS without packing a NAL unit. Checks the parser's level,
	/// transform hierarchy and picture size limits as well as the wire fields.
	pub fn syntax(self) -> Result<Sps, WriteError> {
		self.0.syntax()
	}

	#[cfg(test)]
	fn fields(self) -> Result<api::SpsFields, WriteError> {
		self.0.fields()
	}
}

/// Builds the PPS used by the low-latency Main-profile writer.
#[derive(Clone, Copy)]
pub struct PpsBuilder(api::PpsBuilder);

impl fmt::Debug for PpsBuilder {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("PpsBuilder").field("tools", &self.0.tools).finish()
	}
}

impl PpsBuilder {
	pub fn new(tools: Tools) -> Self {
		Self(api::PpsBuilder::new(tools))
	}

	pub fn build(self) -> Result<EncodedHeader, WriteError> {
		self.0.build().map(EncodedHeader)
	}

	/// Build the typed PPS without packing a NAL unit.
	pub fn syntax(self) -> Result<Pps, WriteError> {
		self.0.syntax()
	}
}

/// Builds an IDR, P, or generalized-B one-slice header.
#[derive(Clone, Copy)]
pub struct SliceHeaderBuilder(api::SliceHeaderBuilder);

impl fmt::Debug for SliceHeaderBuilder {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("SliceHeaderBuilder")
			.field("nal_type", &self.0.nal_type)
			.field("slice_type", &self.0.slice_type)
			.field("count", &self.0.count)
			.field("tools", &self.0.tools)
			.finish()
	}
}

impl SliceHeaderBuilder {
	pub fn new(nal_type: u8, slice_type: SliceType, tools: Tools) -> Self {
		Self(api::SliceHeaderBuilder::new(nal_type, slice_type, tools))
	}

	pub fn count(self, count: u32) -> Self {
		Self(self.0.count(count))
	}

	/// Build the typed header without packing a NAL unit or requiring slice data.
	pub fn syntax(self) -> Result<SliceHeader, WriteError> {
		self.0.syntax()
	}

	pub fn build(self) -> Result<EncodedHeader, WriteError> {
		self.0.build().map(EncodedHeader)
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{ParseError, Parser, Unit};

	const TRAIL_R: u8 = 1;
	const IDR_W_RADL: u8 = 19;

	fn encoded(written: Result<Vec<u8>, ParseError>) -> Result<EncodedHeader, WriteError> {
		let bytes = written.map_err(|error| match error {
			ParseError::OutOfMemory => WriteError::OutOfMemory,
			_ => WriteError::Range,
		})?;
		let bit_length = bytes.len() as u32 * 8;
		Ok(EncodedHeader(api::EncodedHeader { bytes, bit_length }))
	}

	fn tools() -> Tools {
		Tools {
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
		}
	}

	fn parse_all(tools: Tools, slice_type: SliceType, nal_type: u8) {
		let (coded_width, coded_height, visible_width, visible_height) = if tools.log2_min_cb == 6 {
			(1280, 768, 1278, 766)
		} else {
			(1280, 736, 1278, 734)
		};
		let fps = NonZeroU32::new(30).unwrap();
		let video = VpsBuilder::new(93).framerate(fps);
		let sequence = SpsBuilder::new(93, tools)
			.resolution(coded_width, coded_height, visible_width, visible_height)
			.framerate(fps)
			.colour(6, 1, 6, true);
		let picture = PpsBuilder::new(tools);
		let segment = SliceHeaderBuilder::new(nal_type, slice_type, tools).count(1);
		let vps = video.build().unwrap();
		let sps = sequence.build().unwrap();
		let pps = picture.build().unwrap();
		let slice = segment.build().unwrap();
		let mut parser = Parser::new(1 << 20);
		match parser.parse(&vps.bytes()[4..]).unwrap() {
			Unit::Vps { vps, .. } => {
				assert_eq!(*vps, video.syntax().unwrap());
				assert_eq!(vps.video_parameter_set_id, 0);
				assert_eq!(vps.max_sub_layers_minus1, 0);
				assert_eq!(vps.profile_tier_level.general_level_idc, 93);
				let timing = vps.timing.unwrap();
				assert_eq!(timing.num_units_in_tick, 1);
				assert_eq!(timing.time_scale, 30);
			}
			_ => panic!("unexpected VPS parse result"),
		}
		match parser.parse(&sps.bytes()[4..]).unwrap() {
			Unit::Sps { sps, .. } => {
				assert_eq!(*sps, sequence.syntax().unwrap());
				assert_eq!(sps.pic_width_in_luma_samples, coded_width as u16);
				assert_eq!(sps.pic_height_in_luma_samples, coded_height as u16);
				let window = sps.conformance_window.unwrap();
				assert_eq!(window.right, (coded_width - visible_width) / 2);
				assert_eq!(window.bottom, (coded_height - visible_height) / 2);
				assert_eq!(
					sps.log2_min_luma_coding_block_size_minus3,
					(tools.log2_min_cb - 3) as u8
				);
				assert_eq!(
					sps.log2_diff_max_min_luma_coding_block_size,
					(tools.log2_ctb - tools.log2_min_cb) as u8
				);
				assert_eq!(
					sps.log2_min_luma_transform_block_size_minus2,
					(tools.log2_min_tb - 2) as u8
				);
				assert_eq!(
					sps.log2_diff_max_min_luma_transform_block_size,
					(tools.log2_max_tb - tools.log2_min_tb) as u8
				);
				assert_eq!(sps.max_transform_hierarchy_depth_inter, tools.depth_inter as u8);
				assert_eq!(sps.max_transform_hierarchy_depth_intra, tools.depth_intra as u8);
				assert_eq!(sps.amp_enabled_flag, tools.amp);
				assert_eq!(sps.sample_adaptive_offset_enabled_flag, tools.sao);
				assert_eq!(sps.temporal_mvp_enabled_flag, tools.temporal_mvp);
				let vui = sps.vui.as_ref().unwrap();
				let signal = vui.video_signal.as_ref().unwrap();
				assert_eq!(
					(
						signal.colour_primaries,
						signal.transfer_characteristics,
						signal.matrix_coeffs
					),
					(6, 1, 6)
				);
				assert!(signal.video_full_range_flag);
				let timing = vui.timing.as_ref().unwrap();
				assert_eq!((timing.num_units_in_tick, timing.time_scale), (1, 30));
			}
			_ => panic!("unexpected SPS parse result"),
		}
		match parser.parse(&pps.bytes()[4..]).unwrap() {
			Unit::Pps { pps, .. } => {
				assert_eq!(*pps, picture.syntax().unwrap());
				assert_eq!(pps.pic_parameter_set_id, 0);
				assert_eq!(pps.seq_parameter_set_id, 0);
				assert_eq!(pps.transform_skip_enabled_flag, tools.transform_skip);
				assert_eq!(
					pps.diff_cu_qp_delta_depth,
					tools.cu_qp_delta.then_some((tools.log2_ctb - tools.log2_min_cb) as u8)
				);
			}
			_ => panic!("unexpected PPS parse result"),
		}
		// Parser::parse requires a byte of slice data after the aligned header. VA-API
		// receives that data from the coded buffer, so supply a minimal payload here.
		let mut slice_with_data = slice.into_bytes();
		slice_with_data.push(0xc0);
		match parser.parse(&slice_with_data[4..]).unwrap() {
			Unit::Slice { header, .. } => {
				assert_eq!(header, segment.syntax().unwrap());
				assert_eq!(header.type_, slice_type);
				assert_eq!(header.pic_parameter_set_id, 0);
				assert_eq!(header.pic_order_cnt_lsb, if nal_type == IDR_W_RADL { 0 } else { 1 });
				assert_eq!(
					header.temporal_mvp_enabled_flag,
					nal_type != IDR_W_RADL && tools.temporal_mvp
				);
				assert_eq!(header.sao_luma_flag, tools.sao);
				assert_eq!(header.sao_chroma_flag, tools.sao);
			}
			_ => panic!("unexpected slice parse result"),
		}
	}

	#[test]
	fn headers_preserve_both_clock_fields() {
		for (num, den) in [(30_000, 1_001), (1, 2), (60, 2), (u32::MAX, u32::MAX - 1)] {
			let (num, den) = (NonZeroU32::new(num).unwrap(), NonZeroU32::new(den).unwrap());
			let video = VpsBuilder::new(93).framerate_ratio(num, den);
			let sequence = SpsBuilder::new(93, tools())
				.resolution(1280, 720, 1280, 720)
				.framerate_ratio(num, den);
			let mut parser = Parser::new(1 << 20);
			let Unit::Vps { vps, .. } = parser.parse(&video.build().unwrap().bytes()[4..]).unwrap() else {
				panic!("expected VPS");
			};
			let Unit::Sps { sps, .. } = parser.parse(&sequence.build().unwrap().bytes()[4..]).unwrap() else {
				panic!("expected SPS");
			};
			assert_eq!(*vps, video.syntax().unwrap());
			assert_eq!(*sps, sequence.syntax().unwrap());
			let clock = vps.timing.unwrap();
			assert_eq!((clock.time_scale, clock.num_units_in_tick), (num.get(), den.get()));
			let timing = sps.vui.as_ref().unwrap().timing.unwrap();
			assert_eq!((timing.time_scale, timing.num_units_in_tick), (num.get(), den.get()));
			assert!(sps.conformance_window.is_none());
		}
	}

	#[test]
	fn typed_headers_refuse_unparseable_inputs() {
		assert_eq!(VpsBuilder::new(0).syntax(), Err(WriteError::Range));
		assert_eq!(
			SpsBuilder::new(30, tools()).resolution(1280, 720, 1280, 720).syntax(),
			Err(WriteError::Range)
		);
		assert_eq!(
			SpsBuilder::new(93, tools()).resolution(1280, 720, 1281, 720).syntax(),
			Err(WriteError::Dimensions)
		);
		let deep = Tools {
			log2_min_tb: 3,
			..tools()
		};
		assert_eq!(
			SpsBuilder::new(93, deep).resolution(1280, 720, 1280, 720).syntax(),
			Err(WriteError::Range)
		);
		assert_eq!(
			SliceHeaderBuilder::new(IDR_W_RADL, SliceType::P, tools()).syntax(),
			Err(WriteError::Range)
		);
	}

	#[test]
	fn zero_level_is_out_of_range() {
		assert_eq!(VpsBuilder::new(0).build(), Err(WriteError::Range));
		assert_eq!(
			SpsBuilder::new(0, tools()).resolution(1280, 720, 1280, 720).build(),
			Err(WriteError::Range)
		);
	}

	#[test]
	fn coded_size_must_align_to_the_minimum_coding_block() {
		let builder = SpsBuilder::new(93, tools());
		for (width, height) in [(1288, 720), (1280, 728)] {
			assert_eq!(
				builder.resolution(width, height, 1280, 720).build(),
				Err(WriteError::Dimensions)
			);
		}
		// The same crop is valid with 8-sample minimum coding blocks.
		let smaller = Tools {
			log2_min_cb: 3,
			..tools()
		};
		let header = SpsBuilder::new(93, smaller)
			.resolution(1288, 728, 1280, 720)
			.build()
			.unwrap();
		let mut parser = Parser::new(1 << 20);
		let Unit::Sps { sps, .. } = parser.parse(&header.bytes()[4..]).unwrap() else {
			panic!("expected SPS");
		};
		assert_eq!(
			(sps.pic_width_in_luma_samples, sps.pic_height_in_luma_samples),
			(1288, 728)
		);
	}

	#[test]
	fn raw_writers_refuse_unrepresentable_fields() {
		let fields = SpsBuilder::new(93, tools())
			.resolution(1280, 720, 1280, 720)
			.fields()
			.unwrap();
		let rejected = |written| encoded(written) == Err(WriteError::Range);
		assert!(rejected(api::write_vps(93, 0, 1)));
		assert!(rejected(api::write_vps(93, 30, 0)));
		for invalid in [
			api::SpsFields { num: 0, ..fields },
			api::SpsFields { den: 0, ..fields },
			api::SpsFields {
				coded_width: u32::MAX,
				..fields
			},
			api::SpsFields {
				depth_inter: u32::MAX,
				..fields
			},
		] {
			assert!(rejected(api::write_sps(invalid)));
			assert!(api::build_sps(invalid).is_err());
		}
		assert!(rejected(api::write_pps(false, true, u32::MAX)));
		assert!(rejected(api::write_slice(TRAIL_R, 3, 1, false, false)));
		assert_eq!(encoded(Err(ParseError::OutOfMemory)), Err(WriteError::OutOfMemory));
	}

	#[test]
	fn headers_round_trip_through_parser() {
		parse_all(tools(), SliceType::I, IDR_W_RADL);
		parse_all(tools(), SliceType::P, TRAIL_R);
		parse_all(tools(), SliceType::B, TRAIL_R);
		parse_all(
			Tools {
				log2_min_cb: 6,
				log2_ctb: 6,
				log2_max_tb: 5,
				..tools()
			},
			SliceType::P,
			TRAIL_R,
		);
	}

	#[test]
	fn every_tool_flag_round_trips() {
		for amp in [false, true] {
			for sao in [false, true] {
				for temporal_mvp in [false, true] {
					for transform_skip in [false, true] {
						for cu_qp_delta in [false, true] {
							let mut current = tools();
							current.amp = amp;
							current.sao = sao;
							current.temporal_mvp = temporal_mvp;
							current.transform_skip = transform_skip;
							current.cu_qp_delta = cu_qp_delta;
							parse_all(current, SliceType::P, TRAIL_R);
							parse_all(current, SliceType::B, TRAIL_R);
							parse_all(current, SliceType::I, IDR_W_RADL);
							parse_all(current, SliceType::I, TRAIL_R);
						}
					}
				}
			}
		}
	}

	#[test]
	fn headers_escape_emulation_patterns() {
		let mut escapes = 0;
		let mut check = |header: EncodedHeader| {
			let bytes = header.bytes();
			assert_eq!(header.bit_length() as usize, bytes.len() * 8);
			let mut zeros = 0;
			for &byte in &bytes[6..] {
				if zeros >= 2 && byte <= 2 {
					panic!("unescaped emulation pattern in {bytes:?}");
				}
				zeros = if byte == 0 { zeros + 1 } else { 0 };
			}
			for window in bytes[6..].windows(4) {
				if window[..3] == [0, 0, 3] && window[3] < 4 {
					escapes += 1;
				}
			}
		};
		let tools = tools();
		check(
			VpsBuilder::new(93)
				.framerate(NonZeroU32::new(30).unwrap())
				.build()
				.unwrap(),
		);
		for colour in [(6, 1, 6, false), (6, 1, 6, true), (1, 1, 1, false), (1, 1, 1, true)] {
			check(
				SpsBuilder::new(93, tools)
					.resolution(1280, 736, 1278, 734)
					.framerate(NonZeroU32::new(30).unwrap())
					.colour(colour.0, colour.1, colour.2, colour.3)
					.build()
					.unwrap(),
			);
		}
		for transform_skip in [false, true] {
			for cu_qp_delta in [false, true] {
				check(
					PpsBuilder::new(Tools {
						transform_skip,
						cu_qp_delta,
						..tools
					})
					.build()
					.unwrap(),
				);
			}
		}
		for (slice_type, nal_type) in [
			(SliceType::I, IDR_W_RADL),
			(SliceType::P, TRAIL_R),
			(SliceType::B, TRAIL_R),
		] {
			check(
				SliceHeaderBuilder::new(nal_type, slice_type, tools)
					.count(1)
					.build()
					.unwrap(),
			);
		}
		assert!(escapes > 0, "expected at least one emulation-prevention byte");
	}
}
