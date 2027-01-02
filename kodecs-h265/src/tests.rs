use super::*;
use crate::api::{decode_cases, inter_cases, kernel_cases, write_cases};
use std::{hash::Hasher, sync::Arc};

/// Compare the translated parser with the interpreter, including cases tagged for Miri.
#[test]
fn translation_matches_the_interpreter() {
	let mut compared = 0;
	let mut writer_compared = 0;
	let mut decode_compared = 0;
	let mut inter_compared = 0;
	let mut kernel_compared = 0;
	for (index, line) in include_str!("../mir/cases.txt").lines().enumerate() {
		// snek tags the cases that are quick enough for Miri.
		let fields: Vec<_> = line.strip_suffix(" miri").unwrap_or(line).split(' ').collect();
		let (program, hex, expected) = match fields.as_slice() {
			[
				program @ ("stream_cases" | "write_cases" | "decode_cases" | "kernel_cases" | "inter_cases"),
				hex,
				expected,
			] => (*program, *hex, *expected),
			["dpb_cases", ..] => continue,

			_ => panic!("unexpected record on line {}", index + 1),
		};
		let input: Vec<_> = (0..hex.len())
			.step_by(2)
			.map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
			.collect();
		let actual = match program {
			"stream_cases" => stream_cases(&input),
			"write_cases" => write_cases(&input),
			"decode_cases" => decode_cases(&input),
			"inter_cases" => inter_cases(&input),
			"kernel_cases" => kernel_cases(&input),
			_ => unreachable!(),
		};
		assert_eq!(actual, expected.parse::<u64>().unwrap(), "line {}", index + 1);
		match program {
			"stream_cases" => compared += 1,
			"write_cases" => writer_compared += 1,
			"decode_cases" => decode_compared += 1,
			"kernel_cases" => kernel_compared += 1,
			_ => inter_compared += 1,
		}
	}
	assert_eq!(compared, 181);
	assert_eq!(decode_compared, 3);
	assert_eq!(inter_compared, 10);
	assert_eq!(kernel_compared, 32);
	assert!(writer_compared > 0);
}

#[derive(Clone, Copy)]
struct Fnv(u64);

impl Hasher for Fnv {
	fn finish(&self) -> u64 {
		self.0
	}

	fn write(&mut self, bytes: &[u8]) {
		for byte in bytes {
			self.0 = (self.0 ^ u64::from(*byte)).wrapping_mul(0x1000_0000_01b3);
		}
	}
}

#[test]
fn translation_matches_dpb_cases() {
	let mut compared = 0;
	for (index, line) in include_str!("../mir/cases.txt").lines().enumerate() {
		let fields: Vec<_> = line.strip_suffix(" miri").unwrap_or(line).split(' ').collect();
		let (hex, expected) = match fields.as_slice() {
			["dpb_cases", hex, expected] => (*hex, *expected),
			["stream_cases", ..] => continue,
			["write_cases" | "decode_cases" | "kernel_cases" | "inter_cases", ..] => continue,
			_ => panic!("unexpected record on line {}", index + 1),
		};
		let input: Vec<_> = (0..hex.len())
			.step_by(2)
			.map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
			.collect();
		assert_eq!(
			dpb_cases(&input),
			expected.parse::<u64>().unwrap(),
			"line {}",
			index + 1
		);
		compared += 1;
	}
	assert_eq!(compared, 4);
}

/// Adds a value's text, which doesn't depend on how `mir2rs` lays its type out, as what `Hash` feeds does.
fn record(hash: &mut Fnv, value: &impl std::fmt::Debug) {
	hash.write(format!("{value:?}").as_bytes());
}

fn rust_stream_cases(bytes: &[u8]) -> u64 {
	let mut hash = Fnv(0xcbf2_9ce4_8422_2325);
	let mut parser = Parser::new(MAX_BYTES);
	let mut independent = None;
	let mut tracker = PocTracker::new();
	let mut units = Units::new(bytes);
	loop {
		match units.next(MAX_BYTES) {
			Ok(Some(nalu)) => {
				record(&mut hash, &nalu.kind());
				record(&mut hash, &nalu.layer());
				record(&mut hash, &nalu.temporal_id());
				record(&mut hash, &nalu.data().len());
				record(&mut hash, &au_boundary(nalu.data()));
				match nalu.kind() {
					32 => {
						record(&mut hash, &Vps::parse(&nalu));
						record(&mut hash, &parser.parse_vps(&nalu));
						record(&mut hash, &parser.vps(0).as_deref());
					}
					33 => {
						record(&mut hash, &Sps::parse(&nalu));
						record(&mut hash, &SpsMetadata::parse(&nalu));
						let id = parser.parse_sps(&nalu);
						record(&mut hash, &id);
						if let Some(sps) = parser.sps(id.unwrap_or(0)) {
							record(&mut hash, &sps);
							record(&mut hash, &sps.visible_rectangle());
							record(&mut hash, &sps.max_dpb_size());
						}
					}
					34 => {
						let id = parser.parse_pps(&nalu);
						record(&mut hash, &id);
						record(&mut hash, &parser.pps(id.unwrap_or(0)).as_deref());
					}
					_ if nalu.is_slice() => {
						let header = parser.parse_slice(&nalu);
						record(&mut hash, &header);
						if let Ok(header) = header {
							if header.first_slice_segment_in_pic_flag
								&& let Some(pps) = parser.pps(header.pic_parameter_set_id)
								&& let Some(sps) = parser.sps(pps.seq_parameter_set_id)
							{
								match tracker.derive(&nalu, &header, sps.log2_max_pic_order_cnt_lsb_minus4) {
									Ok((output, update)) => {
										record(&mut hash, &output);
										tracker.commit(update);
									}
									Err(error) => record(&mut hash, &error),
								}
							}
							if !header.dependent_slice_segment_flag {
								independent = Some(header);
							} else if let Some(from) = independent.as_ref() {
								let mut whole = header;
								whole.inherit(from).unwrap();
								record(&mut hash, &whole);
							}
						}
					}
					36 => tracker.end_of_sequence(),
					37 => tracker.end_of_bitstream(),
					_ => {}
				}
			}
			Ok(None) => break,
			Err(error) => {
				record(&mut hash, &error);
				break;
			}
		}
	}
	hash.finish()
}

#[test]
fn rust_parser_replays_all_recorded_streams() {
	let mut digest = Fnv(0xcbf2_9ce4_8422_2325);
	for (index, line) in include_str!("../mir/cases.txt").lines().enumerate() {
		let fields: Vec<_> = line.split(' ').collect();
		let hex = match fields.as_slice() {
			["stream_cases", hex, ..] => *hex,
			[
				"write_cases" | "dpb_cases" | "decode_cases" | "kernel_cases" | "inter_cases",
				..,
			] => continue,
			_ => panic!("unexpected record on line {}", index + 1),
		};
		let input: Vec<_> = (0..hex.len())
			.step_by(2)
			.map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
			.collect();
		// The shell and generated code use the same dispatch and parser inputs. The recorded
		// digests hash Rattle's own encoding of each value, so fold the shell results into a
		// checked-in aggregate oracle while keeping the generated translation parity check
		// above as the wire-level oracle.
		digest.write(&rust_stream_cases(&input).to_le_bytes());
	}
	assert_eq!(digest.finish(), 0x1e3a_3030_0907_8ed1);
}

fn sps_from(bytes: &[u8]) -> Result<Sps, ParseError> {
	Sps::parse(&Nalu::new(bytes, MAX_BYTES)?)
}

fn head_from(bytes: &[u8]) -> Result<Sps, ParseError> {
	Sps::parse(&Nalu::new(bytes, MAX_BYTES)?)
}

fn vps_from(bytes: &[u8]) -> Result<Vps, ParseError> {
	Vps::parse(&Nalu::new(bytes, MAX_BYTES)?)
}

fn default_lists() -> ScalingLists {
	ScalingLists::inferred()
}

/// Default byte budget for the test fixtures.
pub(crate) const MAX_BYTES: usize = 1 << 20;

/// The streams under `tests/data`: libx265's, and a camera's from an MPEG-TS capture.
pub(crate) const FIXTURES: [&str; 7] = [
	"main10_64x64_hdr10_5f.h265",
	"main444_64x64_scaling_5f.h265",
	"main_200x130_wpp_slices_5f.h265",
	"main_32x32_lossless_2f.h265",
	"main_64x64_bframes_10f.h265",
	"main_64x64_weightp_8f.h265",
	"poc_hevc_ts.h265",
];

pub(crate) fn fixture(name: &str) -> Vec<u8> {
	std::fs::read(format!(
		"{}/tests/data/{name}",
		std::env::var("CARGO_MANIFEST_DIR").unwrap()
	))
	.unwrap()
}

/// Every parameter set and slice segment of every fixture parses, against the parameter
/// sets before it.
#[test]
fn fixtures_parse() {
	for name in FIXTURES {
		let data = fixture(name);
		let mut parser = Parser::new(MAX_BYTES);
		let mut stream = Units::new(&data);
		let mut slices = 0;
		while let Some(nalu) = stream.next(MAX_BYTES).unwrap() {
			match nalu.kind() {
				32 => {
					parser.parse_vps(&nalu).unwrap();
				}
				33 => {
					parser.parse_sps(&nalu).unwrap();
				}
				34 => {
					parser.parse_pps(&nalu).unwrap();
				}
				_ if nalu.is_slice() => {
					let slice = parser.parse_slice(&nalu).unwrap();
					let pps = parser.pps(slice.pic_parameter_set_id).unwrap();
					assert!(slice.segment_address < parser.sps(pps.seq_parameter_set_id).unwrap().pic_size_in_ctbs_y);
					slices += 1;
				}
				_ => {}
			}
		}
		assert!(slices > 0, "{name} holds slices");
	}
}

/// Parameter sets from encoders and cameras, which moq-dev/moq's tests also carry.
mod vectors {
	/// A 1280x720 Main x265 encode's VPS.
	pub const VPS: &[u8] = &[
		0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00,
		0x03, 0x00, 0x5d, 0x95, 0x98, 0x09,
	];
	pub(crate) use crate::fuzz::SPS;
	/// The same encode's PPS.
	pub const PPS: &[u8] = &[0x44, 0x01, 0xc1, 0x72, 0xb4, 0x62, 0x40];

	/// The base-layer SPS of a 128x64 two-view MV-HEVC x265 encode.
	pub const MV_SPS: &[u8] = &[
		0x42, 0x01, 0x01, 0x04, 0x08, 0x00, 0x00, 0x03, 0x00, 0x9f, 0xa8, 0x00, 0x00, 0x03, 0x00, 0x00, 0x1e, 0xa0,
		0x10, 0x20, 0x41, 0x65, 0xba, 0x92, 0x4c, 0xae, 0x01, 0x00, 0x00, 0x03, 0x03, 0xe8, 0x00, 0x00, 0x61, 0xa8,
		0x14, 0x04,
	];
	/// The same encode's second-view SPS, which inherits its profile from the VPS.
	pub const MV_SPS_LAYER1: &[u8] = &[0x42, 0x09, 0x0e, 0x85, 0x92, 0x4c, 0xae, 0x00, 0x50, 0x30];
	/// The same encode's second-view PPS.
	pub const MV_PPS_LAYER1: &[u8] = &[0x44, 0x09, 0x48, 0x57, 0x2b, 0x02, 0x2a, 0x01, 0x40];

	/// A 64x64 Main 10 x265 encode with BT.2020 primaries, PQ transfer, and BT.2020 matrix.
	pub const SPS_HDR10: &[u8] = &[
		0x42, 0x01, 0x01, 0x02, 0x20, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x1e,
		0xa0, 0x20, 0x81, 0x04, 0xd9, 0x65, 0x65, 0x4a, 0x4c, 0x2f, 0x01, 0x6a, 0x12, 0x20, 0x12, 0x08, 0x00, 0x00,
		0x03, 0x00, 0x08, 0x00, 0x00, 0x03, 0x00, 0xc8, 0x40,
	];
	/// A 64x64, 25 fps x265 encode with a B-pyramid and HRD parameters.
	pub const SPS_PYRAMID: &[u8] = &[
		0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x3c,
		0xa0, 0x20, 0x81, 0x05, 0x96, 0x56, 0x59, 0x24, 0xca, 0xf0, 0x16, 0x80, 0x80, 0x00, 0x00, 0x03, 0x00, 0x80,
		0x00, 0x00, 0x0c, 0xb0, 0x0a, 0x48, 0x2f, 0x00, 0x07, 0xa1, 0x20, 0x00, 0xf4, 0x24, 0x40,
	];
	/// An IP camera's 1920x1080 SPS, whose VUI zeroes `matrix_coeffs` on 4:2:0, which E.3.1
	/// forbids and decoders accept.
	pub const SPS_ZERO_COLOUR: &[u8] = &[
		0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00,
		0x96, 0xa0, 0x03, 0xc0, 0x80, 0x11, 0x07, 0xcb, 0x8a, 0xad, 0x3b, 0xa2, 0x4b, 0xb9, 0x08, 0x00, 0x00, 0x03,
		0x00, 0x20, 0x05, 0x26, 0x5c, 0x00, 0x33, 0x7f, 0x98, 0x01,
	];
	/// A 1280x720, 60 fps hevc_nvenc encode.
	pub const SPS_NVENC: &[u8] = &[
		0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x78,
		0xa0, 0x02, 0x80, 0x80, 0x2e, 0x1f, 0x13, 0x96, 0x5d, 0x29, 0x08, 0x46, 0x45, 0xd5, 0x0c, 0x04, 0x04, 0x00,
		0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03, 0x00, 0xf1, 0x80, 0x17, 0x79, 0x44, 0x00, 0x02, 0xdc, 0x6c, 0x00,
		0x00, 0x2d, 0xc6, 0xc0, 0x40,
	];
	/// A 1440x1080 hevc_nvenc encode with 4:3 samples.
	pub const SPS_ANAMORPHIC: &[u8] = &[
		0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x78,
		0xa0, 0x02, 0xd0, 0x80, 0x11, 0x07, 0xcb, 0x96, 0x5d, 0x29, 0x08, 0x46, 0x45, 0xd5, 0x0c, 0x38, 0x04, 0x00,
		0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03, 0x00, 0x79, 0x80, 0x17, 0x79, 0x44, 0x00, 0x02, 0xdc, 0x6c, 0x00,
		0x00, 0xf4, 0x24, 0x04,
	];
	/// x265 with three sub-layers: sub-layer 0 signals its profile, sub-layer 1 its level.
	pub const SPS_SUB_LAYERS: &[u8] = &[
		0x42, 0x01, 0x05, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x5d,
		0x90, 0x00, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x5d, 0xa0,
		0x02, 0x80, 0x80, 0x2d, 0x16, 0x51, 0x59, 0xa4, 0x93, 0x2b, 0xc0, 0x5a, 0x02, 0x00, 0x00, 0x03, 0x00, 0x02,
		0x00, 0x00, 0x03, 0x00, 0x3c, 0x10,
	];
	/// As [`SPS_SUB_LAYERS`], but sub-layer 0 signals both its profile and its level.
	pub const SPS_SUB_LAYER_PROFILE_AND_LEVEL: &[u8] = &[
		0x42, 0x01, 0x05, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x5d,
		0xd0, 0x00, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x5a, 0x5d,
		0xa0, 0x02, 0x80, 0x80, 0x2d, 0x16, 0x51, 0x59, 0xa4, 0x93, 0x2b, 0xc0, 0x5a, 0x02, 0x00, 0x00, 0x03, 0x00,
		0x02, 0x00, 0x00, 0x03, 0x00, 0x3c, 0x10,
	];
	/// scuffle-h265's `sps_parse5` test SPS, which carries `scaling_list_data`.
	pub const SPS_SCALING_LIST: &[u8] = &[
		0x42, 0x01, 0x01, 0x24, 0x08, 0x00, 0x00, 0x03, 0x00, 0x9d, 0x08, 0x00, 0x00, 0x03, 0x00, 0x00, 0x99, 0xb0,
		0x01, 0xe0, 0x20, 0x02, 0x1c, 0x4d, 0x94, 0xd6, 0xed, 0xbe, 0x41, 0x12, 0x64, 0xeb, 0x25, 0x11, 0x44, 0x1a,
		0x6c, 0x9d, 0x64, 0xa2, 0x29, 0x09, 0x26, 0xba, 0xf5, 0xff, 0xeb, 0xfa, 0xfd, 0x7f, 0xeb, 0xf5, 0x44, 0x51,
		0x04, 0x93, 0x5d, 0x7a, 0xff, 0xf5, 0xfd, 0x7e, 0xbf, 0xf5, 0xfa, 0xc8, 0xa4, 0x92, 0x4d, 0x75, 0xeb, 0xff,
		0xd7, 0xf5, 0xfa, 0xff, 0xd7, 0xea, 0x88, 0xa2, 0x24, 0x93, 0x5d, 0x7a, 0xff, 0xf5, 0xfd, 0x7e, 0xbf, 0xf5,
		0xfa, 0xc8, 0x94, 0x08, 0x53, 0x49, 0x29, 0x24, 0x89, 0x55, 0x12, 0xa5, 0x2a, 0x94, 0xc1, 0x35, 0x01, 0x01,
		0x01, 0x03, 0xb8, 0x40, 0x20, 0x80,
	];
	/// scuffle-h265's `sps_parse_inter_ref_prediction` test SPS: 26 short-term RPSs, most of them
	/// predicted from the one before.
	pub const SPS_INTER_RPS: &[u8] = &[
		0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00,
		0x00, 0xa0, 0x0b, 0x08, 0x04, 0x85, 0x96, 0x5e, 0x49, 0x1b, 0x60, 0xd9, 0x78, 0x88, 0x88, 0x8f, 0xe7, 0x9f,
		0xcf, 0xe7, 0xf3, 0xf9, 0xfc, 0xf2, 0xff, 0xff, 0xff, 0xcf, 0xe7, 0xf3, 0xf9, 0xfc, 0xfe, 0x7f, 0x3f, 0x3f,
		0x9f, 0xcf, 0xe7, 0xf3, 0xf9, 0xdb, 0x20,
	];

	/// Every SPS above that parses.
	pub const SPSES: [&[u8]; 11] = [
		SPS,
		MV_SPS,
		SPS_HDR10,
		SPS_PYRAMID,
		SPS_ZERO_COLOUR,
		SPS_NVENC,
		SPS_ANAMORPHIC,
		SPS_SUB_LAYERS,
		SPS_SUB_LAYER_PROFILE_AND_LEVEL,
		SPS_SCALING_LIST,
		SPS_INTER_RPS,
	];
}

#[test]
fn framing_and_parser_budgets_are_independent() {
	let bytes = vectors::SPS;
	let limit = bytes.len();
	assert!(matches!(Nalu::new(bytes, limit - 1), Err(ParseError::Budget)));
	let nalu = Nalu::new(bytes, limit).unwrap();
	let mut parser = Parser::new(limit);
	let id = parser.parse_sps(&nalu).unwrap();
	let larger = [bytes, &[0xff]].concat();
	let other = Nalu::new(&larger, larger.len()).unwrap();
	assert_eq!(parser.parse_sps(&other), Err(ParseError::Budget));
	assert_eq!(
		parser.sps(id).as_deref().map(|it| it.seq_parameter_set_id),
		Some(Sps::parse(&nalu).unwrap().seq_parameter_set_id)
	);

	let stream = [&[0, 0, 1][..], bytes, &[0, 0, 1], vectors::PPS].concat();
	let mut units = Units::new(&stream);
	assert!(matches!(units.next(limit - 1), Err(ParseError::Budget)));
	assert!(units.next(limit).unwrap().is_none());
	let mut units = Units::new(&stream);
	assert_eq!(units.next(limit).unwrap().unwrap().data(), bytes);
	assert_eq!(units.next(limit).unwrap().unwrap().data(), vectors::PPS);
	assert!(units.next(limit).unwrap().is_none());
}

#[test]
fn typed_units_advance_stream_and_share_parameter_sets() {
	let mut parser = Parser::new(MAX_BYTES);
	let bytes = [&[0, 0, 1][..], vectors::VPS].concat();
	let mut stream = bytes.as_slice();
	match parser.next(&mut stream).unwrap() {
		Some(Unit::Vps { vps, .. }) => assert_eq!(vps.video_parameter_set_id, 0),
		_ => panic!("unexpected unit"),
	}
	assert!(stream.is_empty());

	let mut parser = Parser::new(MAX_BYTES);
	let vps = match parser.parse(vectors::VPS).unwrap() {
		Unit::Vps { vps, .. } => vps,
		_ => panic!("unexpected unit"),
	};
	assert_eq!(vps.video_parameter_set_id, 0);
	let nalu = Nalu::new(vectors::SPS, MAX_BYTES).unwrap();
	match parser.parse_unit(nalu, nalu.data().len()).unwrap() {
		Unit::Sps { sps, .. } => assert_eq!(sps.seq_parameter_set_id, 0),
		_ => panic!("unexpected unit"),
	}
	let pps = Nalu::new(vectors::PPS, MAX_BYTES).unwrap();
	parser.parse_unit(pps, pps.data().len()).unwrap();
	let clone = parser.clone();
	assert!(Arc::ptr_eq(&parser.sps(0).unwrap(), &clone.sps(0).unwrap()));
	assert!(Arc::ptr_eq(&parser.pps(0).unwrap(), &clone.pps(0).unwrap()));
}

#[test]
fn framing_error_consumes_the_stream() {
	let mut parser = Parser::new(vectors::VPS.len() - 1);
	let bytes = [&[0, 0, 1][..], vectors::VPS].concat();
	let mut stream = bytes.as_slice();
	assert!(matches!(parser.next(&mut stream), Err(ParseError::Budget)));
	assert!(stream.is_empty());
}

#[test]
fn direct_slice_parse_enforces_the_budget() {
	let slice = units("main_64x64_bframes_10f.h265")
		.into_iter()
		.find(|nalu| nalu.is_slice())
		.unwrap();
	let mut parser = Parser::new(slice.data().len() - 1);
	assert_eq!(parser.parse_slice(&slice), Err(ParseError::Budget));
}

#[test]
fn damaged_vps_replaces_nothing() {
	let mut parser = Parser::new(MAX_BYTES);
	let vps = Nalu::new(vectors::VPS, MAX_BYTES).unwrap();
	parser.parse_vps(&vps).unwrap();
	assert!(parser.vps(0).is_some());
	let mut damaged = vectors::VPS.to_vec();
	let at = damaged.len() - 1;
	damaged.splice(at..at, [0, 0, 0]);
	let damaged = Nalu::new(&damaged, MAX_BYTES).unwrap();
	assert!(parser.parse_vps(&damaged).is_err());
	assert!(parser.vps(0).is_none());
}

/// Units split on 3- and 4-byte start codes, without the zeros after them. Empty units, invalid
/// headers and a last start code with too little after it are skipped, and an end of sequence keeps
/// only its header.
#[test]
fn annex_b_splits_into_valid_units() {
	let split = |stream: &'static [u8]| -> Vec<&'static [u8]> {
		let mut units = Units::new(stream);
		std::iter::from_fn(|| units.next(MAX_BYTES).unwrap().map(|nalu| nalu.data())).collect()
	};
	assert_eq!(
		split(&[
			0, 0, 0, 1, 0x40, 1, 1, 2, 0, 0, 0, 1, 0x42, 1, 3, 0, 0, 1, 0x26, 1, 4, 5, 0
		]),
		[&[0x40, 1, 1, 2][..], &[0x42, 1, 3], &[0x26, 1, 4, 5]]
	);
	assert_eq!(
		split(&[0, 0, 1, 0xc0, 1, 7, 0, 0, 1, 0x42, 0, 7, 0, 0, 1, 0x42, 1, 3]),
		[[0x42, 1, 3]]
	);
	assert_eq!(
		split(&[0, 0, 1, 0, 0, 0, 1, 0x48, 1, 7, 0, 0, 1, 0x42, 1, 3, 0, 0]),
		[&[0x48, 1][..], &[0x42, 1, 3]]
	);
	assert!(split(&[0, 0, 1]).is_empty());
	assert!(split(&[0, 0, 1, 0x40]).is_empty());

	let nalu = Nalu::new(&[0x43, 0x0a, 3], MAX_BYTES).unwrap();
	assert_eq!((nalu.kind(), nalu.layer(), nalu.temporal_id()), (33, 33, 1));
	assert_eq!(nalu.payload(), [3]);
}

/// Every vector parses to its trailing bits and exposes matching metadata.
#[test]
fn vectors_parse() {
	for nal in vectors::SPSES {
		let sps = sps_from(nal).unwrap();
		let nalu = Nalu::new(nal, MAX_BYTES).unwrap();
		assert_eq!(Sps::peek_id(&nalu), Ok(sps.seq_parameter_set_id));
		let metadata = SpsMetadata::parse(&nalu).unwrap();
		assert_eq!(metadata.profile_tier_level, sps.profile_tier_level);
		assert_eq!(metadata.seq_parameter_set_id, sps.seq_parameter_set_id);
		assert_eq!(metadata.pic_width_in_luma_samples, sps.pic_width_in_luma_samples);
	}
	let camera = sps_from(vectors::SPS_ZERO_COLOUR).unwrap();
	let metadata = SpsMetadata::parse(&Nalu::new(vectors::SPS_ZERO_COLOUR, MAX_BYTES).unwrap()).unwrap();
	assert_eq!(metadata.visible_rectangle(), camera.visible_rectangle());
	let vps = vps_from(vectors::VPS).unwrap();
	assert_eq!(
		vps.profile_tier_level.general.constraint_indicator_flags,
		[0x90, 0, 0, 0, 0, 0]
	);

	let mut parser = Parser::new(MAX_BYTES);
	parser.parse_vps(&Nalu::new(vectors::VPS, MAX_BYTES).unwrap()).unwrap();
	parser.parse_sps(&Nalu::new(vectors::SPS, MAX_BYTES).unwrap()).unwrap();
	let id = parser.parse_pps(&Nalu::new(vectors::PPS, MAX_BYTES).unwrap()).unwrap();
	assert_eq!(Pps::peek_id(&Nalu::new(vectors::PPS, MAX_BYTES).unwrap()), Ok(id));
	let pps = parser.pps(id).unwrap();
	assert_eq!(
		parser.sps(pps.seq_parameter_set_id).unwrap().pic_width_in_luma_samples,
		1280
	);
}

/// The fields of x265's HDR10 and B-pyramid encodes, nvenc's anamorphic one, and a camera's.
#[test]
fn vectors_read_their_fields() {
	let hdr10 = sps_from(vectors::SPS_HDR10).unwrap();
	assert_eq!(
		(hdr10.pic_width_in_luma_samples, hdr10.pic_height_in_luma_samples),
		(64, 64)
	);
	assert_eq!(hdr10.bit_depth_luma_minus8, 2);
	assert_eq!(hdr10.profile_tier_level.general.profile_idc, 2);
	let vui = hdr10.vui.as_ref().unwrap();
	assert!(vui.hrd.is_none());
	assert!(vui.hrd_parameters.sub_layers.iter().all(Option::is_none));
	assert_eq!(
		(
			vui.video_signal.unwrap().colour_primaries,
			vui.video_signal.unwrap().transfer_characteristics,
			vui.video_signal.unwrap().matrix_coeffs,
			vui.video_signal.unwrap().video_full_range_flag
		),
		(9, 16, 9, false)
	);

	let pyramid = sps_from(vectors::SPS_PYRAMID).unwrap();
	assert_eq!(pyramid.max_num_reorder_pics[0], 2);
	let vui = pyramid.vui.as_ref().unwrap();
	let timing = vui.timing.as_ref().unwrap();
	assert_eq!((timing.num_units_in_tick, timing.time_scale), (1, 25));
	let hrd = vui.hrd.as_ref().unwrap();
	assert!(hrd.nal_hrd_parameters_present_flag);
	assert_eq!(hrd.sub_layers[0].as_ref().unwrap().nal.len(), 1);
	assert!(hrd.sub_layers[1..].iter().all(Option::is_none));

	let anamorphic = sps_from(vectors::SPS_ANAMORPHIC).unwrap();
	let rect = anamorphic.visible_rectangle();
	assert_eq!((rect.max.x - rect.min.x, rect.max.y - rect.min.y), (1440, 1080));
	// Table E.1's 4:3.
	assert_eq!(anamorphic.vui.as_ref().unwrap().aspect_ratio_idc, 14);

	// The camera keeps its VUI despite the zeroed matrix.
	let camera = sps_from(vectors::SPS_ZERO_COLOUR).unwrap();
	assert_eq!(
		(camera.pic_width_in_luma_samples, camera.pic_height_in_luma_samples),
		(1920, 1088)
	);
	assert_eq!(camera.visible_rectangle().max, Point { x: 1920, y: 1080 });
	assert_eq!(camera.profile_tier_level.general_level_idc, 150);
	assert_eq!(
		camera
			.vui
			.as_ref()
			.unwrap()
			.video_signal
			.as_ref()
			.unwrap()
			.matrix_coeffs,
		0
	);
	assert!(camera.vui.as_ref().unwrap().timing.is_some());

	let scaling = sps_from(vectors::SPS_SCALING_LIST).unwrap();
	assert!(scaling.scaling_list.is_some());
	assert_ne!(scaling.scaling_list, Some(default_lists()));
	let plain = sps_from(vectors::SPS).unwrap();
	assert!(plain.conformance_window.is_none());
	assert!(plain.pcm.is_none());
	assert!(plain.long_term_ref_pics.is_none());
	assert!(plain.range.is_none());
	assert!(plain.multilayer_extension.is_none());
	assert!(plain.three_d_extension.is_none());
	assert!(plain.scc.is_none());

	let inter = sps_from(vectors::SPS_INTER_RPS).unwrap();
	assert_eq!(inter.short_term_ref_pic_set.len(), 26);
	assert!(inter.short_term_ref_pic_set[1].inter_ref_pic_set_prediction_flag);
}

/// Callers can set any public SPS field, even outside the range of a valid stream.
#[test]
fn any_sps_has_a_window() {
	let mut sps = sps_from(vectors::SPS).unwrap();
	assert_eq!(
		sps.pic_size_in_ctbs_y,
		sps.pic_width_in_ctbs_y * sps.pic_height_in_ctbs_y
	);
	sps.conformance_window = Some(ConformanceWindow {
		left: u32::MAX,
		right: 0,
		top: 0,
		bottom: u32::MAX,
	});
	sps.chroma_array_type = 200;
	sps.pic_size_in_samples_y = u32::MAX;
	sps.profile_tier_level.general_level_idc = 255;
	let shown = sps.visible_rectangle();
	assert_eq!((shown.min.x, shown.max.y), (u32::MAX, 0));
	assert_eq!(sps.max_dpb_size(), 6);

	// Offsets whose luma samples don't fit are all of the picture.
	let nalu = Nalu::new(vectors::SPS, MAX_BYTES).unwrap();
	let mut metadata = SpsMetadata::parse(&nalu).unwrap();
	metadata.conformance_window = Some(ConformanceWindow {
		left: u32::MAX,
		right: u32::MAX,
		top: 1 << 31,
		bottom: 1 << 31,
	});
	sps.conformance_window = metadata.conformance_window;
	sps.chroma_array_type = 1;
	let nothing = Rect {
		min: Point {
			x: u32::MAX,
			y: u32::MAX,
		},
		max: Point { x: 0, y: 0 },
	};
	assert_eq!(
		(metadata.visible_rectangle(), sps.visible_rectangle()),
		(nothing, nothing)
	);

	// Separate planes use one luma sample per window unit even if callers set a subsampled format.
	metadata.separate_colour_plane_flag = true;
	assert_eq!(metadata.visible_rectangle().min.y, 1 << 31);
}

#[test]
fn constraint_indicator_flags() {
	// The NAL carries an emulation prevention byte between the four trailing zeros.
	let profile = sps_from(vectors::SPS_SCALING_LIST).unwrap().profile_tier_level.general;
	assert_eq!(profile.constraint_indicator_flags, [0x9d, 0x08, 0, 0, 0, 0]);
	assert!(profile.max_422chroma_constraint_flag);
	assert!(profile.lower_bit_rate_constraint_flag);

	let mut nal = vectors::SPS.to_vec();
	nal[16] |= 1; // general_inbld_flag immediately before general_level_idc.
	for parse in [sps_from, head_from] {
		let profile = parse(&nal).unwrap().profile_tier_level.general;
		assert_eq!(profile.constraint_indicator_flags, [0x90, 0, 0, 0, 0, 1]);
		assert!(profile.inbld_flag);
	}
}

#[test]
fn metadata_keeps_prefix_when_the_tail_has_a_bad_escape() {
	let mut damaged = vectors::SPS.to_vec();
	let at = damaged.len() - 1;
	damaged.splice(at..at, [0, 0, 0]);
	let metadata = SpsMetadata::parse(&Nalu::new(&damaged, MAX_BYTES).unwrap()).unwrap();
	assert!(metadata.vui.is_err());
	assert_eq!(metadata.seq_parameter_set_id, 0);
	assert_eq!(
		(metadata.pic_width_in_luma_samples, metadata.pic_height_in_luma_samples),
		(1280, 720)
	);
}

/// A sub-layer that signals both its profile and its level carries `sub_layer_level_idc` once
/// (7.3.3), and the sub-layers' ordering, which the SPS signals only for the highest, is
/// inferred for those below.
#[test]
fn sub_layers() {
	let base = sps_from(vectors::SPS).unwrap();
	for nal in [vectors::SPS_SUB_LAYERS, vectors::SPS_SUB_LAYER_PROFILE_AND_LEVEL] {
		let sps = sps_from(nal).unwrap();
		assert_eq!(sps.max_sub_layers_minus1, 2);
		let ptl = &sps.profile_tier_level;
		assert_eq!(ptl.general, base.profile_tier_level.general);
		assert!(ptl.sub_layer_profile_present_flag[0]);
		assert_eq!(ptl.sub_layer[0].profile_idc, 1);
		assert_eq!(ptl.sub_layer[0].constraint_indicator_flags, [0x90, 0, 0, 0, 0, 0]);
		assert_eq!(
			(sps.pic_width_in_luma_samples, sps.pic_height_in_luma_samples),
			(base.pic_width_in_luma_samples, base.pic_height_in_luma_samples)
		);
		assert!(
			sps.max_dec_pic_buffering_minus1[..3]
				.iter()
				.all(|&n| n == sps.max_dec_pic_buffering_minus1[2])
		);
	}
	let ptl = sps_from(vectors::SPS_SUB_LAYERS).unwrap().profile_tier_level;
	assert!(!ptl.sub_layer_level_present_flag[0]);
	assert!(ptl.sub_layer_level_present_flag[1]);
	let ptl = sps_from(vectors::SPS_SUB_LAYER_PROFILE_AND_LEVEL)
		.unwrap()
		.profile_tier_level;
	assert_eq!(ptl.sub_layer_level_idc[0], 90);
}

/// A layer above the base: its SPS inheriting from the VPS is unsupported, and the parser
/// refuses its parameter sets, whose ids would collide with the base layer's.
#[test]
fn enhancement_layers_are_refused() {
	let layer1 = Nalu::new(vectors::MV_SPS_LAYER1, MAX_BYTES).unwrap();
	assert_eq!(Sps::peek_id(&layer1), Ok(1));
	let pps_layer1 = Nalu::new(vectors::MV_PPS_LAYER1, MAX_BYTES).unwrap();
	assert_eq!(Pps::peek_id(&pps_layer1), Ok(1));
	assert_eq!(
		sps_from(vectors::MV_SPS_LAYER1).err(),
		Some(ParseError::Unsupported("SPS inheriting its profile from the VPS"))
	);
	let mut parser = Parser::new(MAX_BYTES);
	parser
		.parse_sps(&Nalu::new(vectors::MV_SPS, MAX_BYTES).unwrap())
		.unwrap();
	for nal in [vectors::MV_SPS_LAYER1, vectors::MV_PPS_LAYER1] {
		let nalu = Nalu::new(nal, MAX_BYTES).unwrap();
		assert_eq!(nalu.layer(), 1);
		assert!(parser.parse_sps(&nalu).is_err());
		assert!(parser.parse_pps(&nalu).is_err());
	}
}

/// Every truncation of every vector is refused.
#[test]
fn truncations_are_refused() {
	for nal in vectors::SPSES {
		// The last byte holds the stop bit, so any shorter NAL unit lacks it.
		for len in 0..nal.len() - 1 {
			assert!(sps_from(&nal[..len]).is_err(), "{len} of {}", nal.len());
		}
	}
	for len in 0..vectors::VPS.len() - 1 {
		assert!(vps_from(&vectors::VPS[..len]).is_err());
	}
	// TemporalId 1, which a parameter set never has.
	let mut nal = vectors::SPS.to_vec();
	nal[1] = 0x02;
	assert!(sps_from(&nal).is_err());
	assert_eq!(sps_from(vectors::PPS).err(), Some(ParseError::NalType(34)));
	assert_eq!(vps_from(vectors::SPS), Err(ParseError::NalType(33)));
}

/// A syntax element of a synthetic RBSP.
#[derive(Clone, Copy)]
enum Field {
	/// `u(n)`: the low `n` bits of the value.
	U(u32, u64),
	Ue(u32),
	/// An exp-Golomb code with 64 leading zeros, past the 32 that 9.2 allows.
	Ue64,
}
use Field::*;

/// A Main 4:2:0 64x64 SPS through `sps_max_latency_increase_plus1`.
const HEAD: &[Field] = &[
	U(4, 0),                 // sps_video_parameter_set_id
	U(3, 0),                 // sps_max_sub_layers_minus1
	U(1, 1),                 // sps_temporal_id_nesting_flag
	U(8, 1),                 // general_profile_space, tier and profile_idc: Main
	U(32, 0x6000_0000),      // general_profile_compatibility_flags
	U(48, 0x9000_0000_0000), // progressive and frame-only, then the reserved bits
	U(8, 93),                // general_level_idc
	Ue(0),                   // sps_seq_parameter_set_id
	Ue(1),                   // chroma_format_idc
	Ue(64),                  // pic_width_in_luma_samples
	Ue(64),                  // pic_height_in_luma_samples
	U(1, 0),                 // conformance_window_flag
	Ue(0),                   // bit_depth_luma_minus8
	Ue(0),                   // bit_depth_chroma_minus8
	Ue(0),                   // log2_max_pic_order_cnt_lsb_minus4
	U(1, 1),                 // sps_sub_layer_ordering_info_present_flag
	Ue(4),                   // sps_max_dec_pic_buffering_minus1
	Ue(0),                   // sps_max_num_reorder_pics
	Ue(0),                   // sps_max_latency_increase_plus1
];

/// 8x8 coding blocks in 16x16 CTBs, 4x4 to 16x16 transform blocks.
const BLOCKS: &[Field] = &[Ue(0), Ue(1), Ue(0), Ue(2), Ue(0), Ue(0)];

/// The RBSP ends: no PCM, RPS, long-term pictures, VUI or extension.
const END: &[Field] = &[U(2, 0), U(1, 0), Ue(0), U(1, 0), U(2, 0), U(1, 0), U(1, 0)];

/// The bytes with trailing bits and the bit offset where those bits start.
fn rbsp(fields: &[&[Field]]) -> (Vec<u8>, usize) {
	let mut bits = Vec::new();
	let mut push = |n: u32, value: u64| bits.extend((0..n).rev().map(|bit| value >> bit & 1 == 1));
	for field in fields.iter().copied().flatten() {
		match *field {
			U(n, value) => push(n, value),
			Ue(value) => {
				let code = u64::from(value) + 1;
				let len = 64 - code.leading_zeros();
				push(len - 1, 0);
				push(len, code);
			}
			Ue64 => {
				push(64, 0);
				push(1, 1);
				push(64, 0);
			}
		}
	}
	// rbsp_trailing_bits: the stop bit, then zeros to the byte.
	let align = bits.len();
	bits.push(true);
	bits.resize(bits.len().next_multiple_of(8), false);
	let rbsp: Vec<u8> = bits
		.chunks(8)
		.map(|byte| byte.iter().fold(0, |out, &bit| out << 1 | u8::from(bit)))
		.collect();
	(rbsp, align)
}

fn escape(rbsp: &[u8]) -> Vec<u8> {
	let mut nal = Vec::new();
	// Insert an emulation prevention byte before 00 00 {00,01,02,03} (7.3.1.1).
	for &byte in rbsp {
		if byte <= 3 && nal.ends_with(&[0, 0]) {
			nal.push(3);
		}
		nal.push(byte);
	}
	nal
}

/// An SPS NAL unit holding `fields`, with its trailing bits and emulation prevention.
fn synthetic(fields: &[&[Field]]) -> Vec<u8> {
	[&[0x42, 0x01][..], &escape(&rbsp(fields).0)].concat()
}

/// E.2.2 signals one schedule per temporal ID, including the highest.
#[test]
fn sub_layers_of_an_hrd() {
	let stream = |highest: u32, last_cpb_minus1: u32| {
		let mut head = HEAD.to_vec();
		head[1] = U(3, highest.into());
		head[15] = U(1, 0); // Only the highest sub-layer signals ordering.
		if highest > 0 {
			head.insert(7, U(16, 0)); // No sub-layer profiles or levels, including padding.
		}
		let mut hrd = vec![
			U(1, 1),
			U(8, 0), // VUI without signal or display fields
			U(1, 1),
			U(32, 1),
			U(32, 25),
			U(1, 0), // timing
			U(1, 1),
			U(1, 1),
			U(1, 1),
			U(1, 0),
			U(23, 0), // NAL and VCL, no sub-picture timing
		];
		for i in 0..=highest {
			let count_minus1 = if i == highest { last_cpb_minus1 } else { 0 };
			hrd.extend([U(1, 1), Ue(i), Ue(count_minus1)]);
			for rate in [i, i + 10] {
				for size in 0..=count_minus1 {
					hrd.extend([Ue(rate), Ue(size), U(1, 0)]);
				}
			}
		}
		synthetic(&[&head, BLOCKS, &[U(1, 0)], &END[..5], &hrd, &[U(2, 0)]])
	};

	for highest in 0..7 {
		let sps = sps_from(&stream(highest, 31)).unwrap();
		let vui = sps.vui.unwrap();
		let hrd = vui.hrd.unwrap();
		assert_eq!(hrd, vui.hrd_parameters);
		for (i, slot) in hrd.sub_layers.iter().enumerate() {
			let i = i as u32;
			if i > highest {
				assert!(slot.is_none());
				continue;
			}
			let layer = slot.as_ref().unwrap();
			let count = if i == highest { 32 } else { 1 };
			assert_eq!((layer.nal.len(), layer.vcl.len()), (count, count));
			assert_eq!(layer.nal[0].bit_rate_value_minus1, i);
			assert_eq!(layer.vcl[0].bit_rate_value_minus1, i + 10);
		}
	}
	let bad = stream(6, 32);
	let error = ParseError::Range(32, 0, 31);
	assert_eq!(sps_from(&bad), Err(error));
	let metadata = SpsMetadata::parse(&Nalu::new(&bad, MAX_BYTES).unwrap()).unwrap();
	assert_eq!(metadata.vui, Err(error));
	assert_eq!(metadata.visible_rectangle().max, Point { x: 64, y: 64 });
	assert_eq!(
		sps_from(&stream(7, 0)),
		Err(ParseError::Invalid("sps_max_sub_layers_minus1"))
	);
}

/// Every branch the vectors leave out: PCM, long-term pictures, a VUI with sub-picture HRD
/// parameters, and every extension.
#[test]
fn synthetic_reads_every_branch() {
	sps_from(&synthetic(&[HEAD, BLOCKS, &[U(1, 0)], END])).unwrap();

	let vui_and_extensions: [&[Field]; 10] = [
		// vui_parameters_present_flag, an extended SAR, overscan, video signal type.
		&[U(1, 1), U(1, 1), U(8, 255), U(16, 4), U(16, 3), U(1, 1), U(1, 0)],
		&[U(1, 1), U(3, 5), U(1, 0), U(1, 1), U(24, 0x01_01_01)],
		// Chroma location, three flags, a default display window.
		&[U(1, 1), Ue(0), Ue(0), U(3, 0), U(1, 1), Ue(1), Ue(1), Ue(1), Ue(1)],
		// Timing with POC proportional to it, then NAL and VCL HRD parameters.
		&[
			U(1, 1),
			U(32, 1001),
			U(32, 60000),
			U(1, 1),
			Ue(1),
			U(1, 1),
			U(1, 1),
			U(1, 1),
		],
		&[U(1, 1), U(19, 0), U(4, 1), U(4, 2), U(4, 0), U(15, 0x5ef7)],
		// One sub-layer without a fixed picture rate, two CPBs, then the NAL and VCL schedules.
		&[U(1, 0), U(1, 0), U(1, 0), Ue(1)],
		&[
			Ue(10),
			Ue(20),
			Ue(1),
			Ue(1),
			U(1, 0),
			Ue(11),
			Ue(19),
			Ue(1),
			Ue(1),
			U(1, 0),
		],
		&[
			Ue(12),
			Ue(18),
			Ue(1),
			Ue(1),
			U(1, 0),
			Ue(13),
			Ue(17),
			Ue(1),
			Ue(1),
			U(1, 0),
		],
		// Bitstream restriction.
		&[U(1, 1), U(3, 0), Ue(0), Ue(0), Ue(0), Ue(0), Ue(0)],
		// Every extension: range, multilayer, 3D (d = 0, then d = 1), then SCC with two palette
		// initializers.
		&[
			U(1, 1),
			U(4, 0xf),
			U(4, 0),
			U(9, 0),
			U(1, 0),
			U(2, 0),
			Ue(0),
			U(4, 0),
			U(3, 0),
			Ue(1),
			U(5, 0),
			U(1, 0),
			U(1, 1),
			Ue(4),
			Ue(2),
			U(1, 1),
			Ue(1),
			U(48, 0x0102_0304_0506),
			U(3, 0),
		],
	];
	let mut fields = vec![
		HEAD,
		BLOCKS,
		&[U(1, 0), U(2, 0)], // scaling_list_enabled_flag, amp and sao
		// pcm_enabled_flag, its sample bit depths, 8x8 to 16x16 blocks, loop filter flag.
		&[U(1, 1), U(4, 7), U(4, 7), Ue(0), Ue(1), U(1, 0)],
		// Two short-term RPSs: {-1, +1}, then the second predicted from it with deltaRps -1.
		&[Ue(2), Ue(1), Ue(1), Ue(0), U(1, 1), Ue(0), U(1, 1)],
		&[U(1, 1), U(1, 1), Ue(0), U(1, 1), U(1, 1), U(1, 1)],
		// Two long-term pictures, then sps_temporal_mvp and strong_intra_smoothing.
		&[U(1, 1), Ue(2), U(4, 3), U(1, 1), U(4, 5), U(1, 0), U(2, 0)],
	];
	fields.extend(vui_and_extensions);
	let sps = sps_from(&synthetic(&fields)).unwrap();

	let pcm = sps.pcm.as_ref().unwrap();
	assert_eq!(pcm.sample_bit_depth_luma_minus1, 7);
	let long_term = sps.long_term_ref_pics.as_ref().unwrap();
	assert_eq!(long_term.count, 2);
	assert_eq!(long_term.poc_lsb[..2], [3, 5]);
	assert_eq!(long_term.used_by_curr_pic[..2], [true, false]);
	assert_eq!(sps.three_d_extension, Some(()));
	let predicted = &sps.short_term_ref_pic_set[1];
	// The set before is {-1, +1}; shifted by -1, +1 lands on the picture itself and drops out.
	assert_eq!((predicted.num_negative_pics, predicted.num_positive_pics), (2, 0));
	assert_eq!(predicted.delta_poc_s0[..2], [-1, -2]);
}

/// A list predicted from an earlier matrix copies it, DC coefficient included (7-42), and the 4:4:4
/// chroma 32x32 lists follow the 16x16 ones.
#[test]
fn scaling_list_prediction_copies_the_reference() {
	let mut lists = vec![U(1, 1), U(1, 1)];
	for (size, matrix) in (0..4).flat_map(|size| (0..6).step_by(if size == 3 { 3 } else { 1 }).map(move |m| (size, m)))
	{
		match (size, matrix) {
			// 16x16 matrix 0 is coded with a DC of 16 and every delta 0. Matrix 1 is predicted from it.
			(2, 0) => {
				lists.extend([U(1, 1), Ue(15)]);
				lists.extend([Ue(0); 64]);
			}
			(2, 1) => lists.extend([U(1, 0), Ue(1)]),
			// The default.
			_ => lists.extend([U(1, 0), Ue(0)]),
		}
	}
	let lists = sps_from(&synthetic(&[HEAD, BLOCKS, &lists, END]))
		.unwrap()
		.scaling_list
		.unwrap();
	let default = default_lists();
	assert_eq!(lists.scaling_list_16x16[..2], [[16; 64]; 2]);
	assert_eq!(lists.scaling_list_dc_coef_minus8_16x16, [8; 6]);
	assert_eq!(lists.scaling_list_16x16[2..], default.scaling_list_16x16[2..]);
	assert_eq!(lists.scaling_list_32x32[1], [16; 64]);
	assert_eq!(lists.scaling_list_32x32[0], default.scaling_list_32x32[0]);
	assert_ne!(default.scaling_list_16x16[1], [16; 64]);
	assert_eq!(lists.scaling_list_4x4, default.scaling_list_4x4);
	assert_eq!(lists.scaling_list_8x8, default.scaling_list_8x8);
}

/// A conformance window that crops away the whole picture, or past it, is refused.
#[test]
fn empty_conformance_window_is_refused() {
	// The 64x64 4:2:0 picture's offsets count pairs of luma samples.
	let window = |offsets: [u32; 4]| {
		let mut head = HEAD.to_vec();
		head.splice(11..12, [U(1, 1)].into_iter().chain(offsets.map(Ue)));
		synthetic(&[&head, BLOCKS, &[U(1, 0)], END])
	};
	let rect = sps_from(&window([1, 2, 3, 4])).unwrap().clone().visible_rectangle();
	assert_eq!((rect.min, rect.max), (Point { x: 2, y: 6 }, Point { x: 60, y: 56 }));
	for offsets in [[0, 32, 0, 0], [16, 17, 0, 0], [0, 0, 32, 0], [0, 0, 0, u32::MAX - 1]] {
		assert!(head_from(&window(offsets)).is_err(), "{offsets:?}");
	}
}

/// A picture larger than its level's `MaxLumaPs` is refused (A.4.1), at Level 6.2's limit when
/// Table A.8 lacks the level, and at none for Level 8.5.
#[test]
fn over_level_pictures_are_refused() {
	let sps = |level: u64, width: u32, height: u32| {
		let mut head = HEAD.to_vec();
		head[6] = U(8, level);
		head[9] = Ue(width);
		head[10] = Ue(height);
		sps_from(&synthetic(&[&head, BLOCKS, &[U(1, 0)], END]))
	};
	// Level 3.1: MaxLumaPs 983,040.
	assert!(sps(93, 1280, 768).is_ok());
	assert_eq!(sps(93, 1280, 776).err(), Some(ParseError::Level));
	// Sides are left to decoders, as kodecs-h264 leaves them.
	assert!(sps(93, 4096, 128).is_ok());
	// A level Table A.8 lacks takes Level 6.2's.
	assert!(sps(240, 8192, 4320).is_ok());
	assert_eq!(sps(240, 8192, 4360).err(), Some(ParseError::Level));
	// Level 8.5 has no limit.
	assert!(sps(255, 8192, 8192).is_ok());
}

/// With nonzero `sps_extension_4bits`, the extension data runs to the stop bit, which must be
/// there.
#[test]
fn extension_data_needs_a_stop_bit() {
	let mut fields = vec![HEAD, BLOCKS, &[U(1, 0)], &END[..END.len() - 1]];
	fields.push(&[U(1, 1), U(4, 0), U(4, 1), U(7, 0x55)]);
	sps_from(&synthetic(&fields)).unwrap();

	// Zero sps_extension_data_flag bits pad the stop bit to the start of the last byte.
	let nal = (0..8)
		.map(|padding| {
			synthetic(&[
				HEAD,
				BLOCKS,
				&[U(1, 0)],
				&END[..END.len() - 1],
				&[U(1, 1), U(4, 0), U(4, 1), U(padding, 0)],
			])
		})
		.find(|nal| nal.last() == Some(&0x80))
		.unwrap();
	sps_from(&nal).unwrap();

	// Zero the stop bit, or drop its byte.
	let mut zeroed = nal.clone();
	*zeroed.last_mut().unwrap() = 0;
	for nal in [&zeroed[..], &nal[..nal.len() - 1]] {
		assert!(sps_from(nal).is_err());
	}
}

/// After the stop bit, only zeros may follow; extension data must still be valid RBSP.
#[test]
fn data_after_the_stop_bit_is_refused() {
	let mut nal = synthetic(&[HEAD, BLOCKS, &[U(1, 0)], END]);
	nal.push(0x80);
	assert!(sps_from(&nal).is_err());
	// The trailing bits are checked with or without the VUI.
	assert!(head_from(&nal).is_err());

	let data = [U(32, 0x5555_5555)].repeat(40);
	let mut nal = synthetic(&[
		HEAD,
		BLOCKS,
		&[U(1, 0)],
		&END[..END.len() - 1],
		&[U(1, 1), U(4, 0), U(4, 1)],
		&data,
	]);
	sps_from(&nal).unwrap();
	// A start code inside the extension data, which emulation prevention forbids.
	let stop = nal.pop().unwrap();
	nal.extend([0x00, 0x00, 0x01, stop]);
	assert!(sps_from(&nal).is_err());
}

/// PCM coding blocks lie between the smallest coding block and the coding tree block, and are at
/// most 32x32 (7.4.3.2.1).
#[test]
fn pcm_block_sizes_are_bounded() {
	const MIN: &str = "log2_min_pcm_luma_coding_block_size_minus3";
	const DIFF: &str = "log2_diff_max_min_pcm_luma_coding_block_size";
	// Each size is the logarithm of a block's, as `MinCbLog2SizeY` is.
	let sps = |min_cb: u32, ctb: u32, min_pcm: u32, max_pcm: u32| {
		let blocks = [Ue(min_cb - 3), Ue(ctb - min_cb), Ue(0), Ue(0), Ue(0), Ue(0)];
		let pcm = [
			U(1, 1),
			U(4, 7),
			U(4, 7),
			Ue(min_pcm - 3),
			Ue(max_pcm - min_pcm),
			U(1, 0),
		];
		let nal = synthetic(&[HEAD, &blocks, &[U(1, 0), U(2, 0)], &pcm, &END[2..]]);
		let sps = sps_from(&nal);
		assert_eq!(head_from(&nal).err(), sps.as_ref().err().copied());
		sps
	};
	for min_cb in 3..=6 {
		for ctb in min_cb..=6 {
			for min_pcm in 3..=5 {
				for max_pcm in min_pcm..=min_pcm + 2 {
					let what = format!("{min_cb} to {ctb}, PCM {min_pcm} to {max_pcm}");
					// The sizes 7.4.3.2.1 allows, listed rather than computed.
					let sizes = match (min_cb, ctb) {
						(3, 3) => 3..=3,
						(3, 4) => 3..=4,
						(3, _) => 3..=5,
						(4, 4) => 4..=4,
						(4, _) => 4..=5,
						_ => 5..=5,
					};
					let expected = if !sizes.contains(&min_pcm) {
						Some(ParseError::Invalid(MIN))
					} else if !sizes.contains(&max_pcm) {
						Some(ParseError::Invalid(DIFF))
					} else {
						None
					};
					assert_eq!(sps(min_cb, ctb, min_pcm, max_pcm).err(), expected, "{what}");
				}
			}
		}
	}

	// The largest blocks there are take 32x32 PCM, the one size whose minimum is below theirs.
	let largest = sps(6, 6, 5, 5).unwrap();
	assert!(largest.pcm.is_some());
	assert_eq!(largest.min_cb_log2_size_y, 6);
	assert_eq!(largest.pcm.as_ref().unwrap().log2_min_luma_coding_block_size_minus3, 2);
	assert_eq!(
		largest.pcm.as_ref().unwrap().log2_diff_max_min_luma_coding_block_size,
		0
	);
}

/// Each value is out of the spec's range, and most would size a loop, an array, or a shift.
#[test]
fn out_of_range_fields_are_refused() {
	// A 32x32 transform block in an 8x8 CTB.
	assert!(
		sps_from(&synthetic(&[
			HEAD,
			&[Ue(0), Ue(0), Ue(3), Ue(0), Ue(0), Ue(0), U(1, 0)],
			END
		]),)
		.is_err()
	);

	// An 8x8 scaling list predicted from the matrix before the first.
	let size_0 = [U(1, 0), Ue(0)].repeat(6);
	let lists = synthetic(&[HEAD, BLOCKS, &[U(1, 1), U(1, 1)], &size_0, &[U(1, 0), Ue(1)], END]);
	assert!(sps_from(&lists).is_err());

	// 64 leading zeros, past the 32 that 9.2 allows.
	let mut head = HEAD.to_vec();
	head[14] = Ue64; // log2_max_pic_order_cnt_lsb_minus4
	assert!(sps_from(&synthetic(&[&head, BLOCKS, &[U(1, 0)], END])).is_err());

	// A decoded picture buffer past MaxDpbSize, with as deep a reorder.
	let mut head = HEAD.to_vec();
	head[16] = Ue(16); // sps_max_dec_pic_buffering_minus1
	head[17] = Ue(16); // sps_max_num_reorder_pics
	assert!(sps_from(&synthetic(&[&head, BLOCKS, &[U(1, 0)], END])).is_err());

	// More pictures reordered than buffered.
	let mut head = HEAD.to_vec();
	head[17] = Ue(5); // sps_max_num_reorder_pics
	assert!(sps_from(&synthetic(&[&head, BLOCKS, &[U(1, 0)], END])).is_err());

	// A palette of 2^32 - 2 entries.
	let end = &END[..END.len() - 1];
	let scc = [
		U(1, 1),
		U(4, 1),
		U(4, 0),
		U(1, 0),
		U(1, 1),
		Ue(u32::MAX - 1),
		Ue(0),
		U(1, 1),
	];
	let palette = synthetic(&[HEAD, BLOCKS, &[U(1, 0)], end, &scc, &[Ue(u32::MAX - 2)]]);
	assert!(sps_from(&palette).is_err());

	// A VUI tick of zero, which a frame rate would divide by.
	let end = &END[..END.len() - 2];
	let vui = [
		U(1, 1),
		U(1, 0),
		U(1, 0),
		U(1, 0),
		U(1, 0),
		U(3, 0),
		U(1, 0),
		U(1, 1),
		U(32, 0),
		U(32, 25),
	];
	let tick = synthetic(&[HEAD, BLOCKS, &[U(1, 0)], end, &vui, &[U(2, 0), U(1, 0), U(1, 0)]]);
	assert!(sps_from(&tick).is_err());
	// Without the VUI its values go unchecked and unkept, but a truncated SPS is still refused.
	let metadata = SpsMetadata::parse(&Nalu::new(&tick, MAX_BYTES).unwrap()).unwrap();
	assert!(metadata.vui.is_err());
	assert_eq!(metadata.pic_width_in_luma_samples, 64);
	assert_eq!(metadata.pic_height_in_luma_samples, 64);
	assert_eq!(metadata.seq_parameter_set_id, 0);
	let truncated = Nalu::new(&tick[..tick.len() - 2], MAX_BYTES).unwrap();
	let metadata = SpsMetadata::parse(&truncated).unwrap();
	assert!(metadata.vui.is_err());
	assert_eq!(
		(metadata.pic_width_in_luma_samples, metadata.pic_height_in_luma_samples),
		(64, 64)
	);

	// Seven sub-layers, past the six that profile_tier_level carries.
	let mut head = HEAD.to_vec();
	head[1] = U(3, 7);
	assert!(sps_from(&synthetic(&[&head, BLOCKS, &[U(1, 0)], END])).is_err());
}

/// The stream's parameter sets and slices, in order.
fn units(name: &str) -> Vec<Nalu<'static>> {
	// Reachable from a static, so Miri still reports any other leak.
	static KEPT: std::sync::Mutex<Vec<&[u8]>> = std::sync::Mutex::new(Vec::new());
	let data: &'static [u8] = fixture(name).leak();
	KEPT.lock().unwrap().push(data);
	let mut stream = Units::new(data);
	std::iter::from_fn(|| stream.next(MAX_BYTES).unwrap()).collect()
}

/// Feeds `units` to `parser`, returning the slice headers.
fn slices(parser: &mut Parser, units: &[Nalu<'static>]) -> Vec<SliceHeader> {
	let mut headers = Vec::new();
	for nalu in units {
		match nalu.kind() {
			32 => {
				parser.parse_vps(nalu).unwrap();
			}
			33 => {
				parser.parse_sps(nalu).unwrap();
			}
			34 => {
				parser.parse_pps(nalu).unwrap();
			}
			_ if nalu.is_slice() => headers.push(parser.parse_slice(nalu).unwrap()),
			_ => {}
		}
	}
	headers
}

/// The fields each fixture exercises: weighted prediction, wavefront entry points, scaling
/// lists, 4:4:4 and 10-bit chroma, HRD, and lossless coding.
#[test]
fn fixtures_read_their_fields() {
	let mut parser = Parser::new(MAX_BYTES);
	let headers = slices(&mut parser, &units("main_64x64_weightp_8f.h265"));
	let pps = parser.pps(0).unwrap();
	assert!(pps.weighted_pred_flag);
	let weighted = headers
		.iter()
		.filter(|header| header.type_ == SliceType::P)
		.collect::<Vec<_>>();
	assert!(!weighted.is_empty());
	assert!(
		weighted
			.iter()
			.any(|header| header.pred_weight_table.luma_weight_l0_flag.iter().any(|&flag| flag))
	);

	let mut parser = Parser::new(MAX_BYTES);
	let headers = slices(&mut parser, &units("main_200x130_wpp_slices_5f.h265"));
	let pps = parser.pps(0).unwrap();
	assert!(pps.entropy_coding_sync_enabled_flag);
	// Two slices a picture, the second starting a row of 32x32 CTBs down the 200x136 picture.
	assert_eq!(parser.sps(pps.seq_parameter_set_id).unwrap().pic_width_in_ctbs_y, 7);
	assert!(headers.iter().any(|header| header.segment_address == 14));
	assert!(
		headers
			.iter()
			.all(|header| header.num_entry_point_offsets as usize == header.entry_point_offset_minus1.len())
	);
	assert!(headers.iter().any(|header| header.num_entry_point_offsets > 0));
	assert!(
		parser
			.sps(pps.seq_parameter_set_id)
			.unwrap()
			.vui
			.as_ref()
			.unwrap()
			.hrd
			.as_ref()
			.unwrap()
			.nal_hrd_parameters_present_flag
	);

	let mut parser = Parser::new(MAX_BYTES);
	slices(&mut parser, &units("main444_64x64_scaling_5f.h265"));
	let sps = parser.sps(0).unwrap();
	assert_eq!(sps.chroma_format_idc, 3);
	assert!(sps.scaling_list_enabled);
	// x265's default lists are Table 7-6's, which the SPS infers rather than signals.
	assert!(!sps.scaling_list.is_some());
	assert_eq!(sps.scaling_list, None);
	// Table E.1's 4:3.
	assert_eq!(sps.vui.as_ref().unwrap().aspect_ratio_idc, 14);

	let mut parser = Parser::new(MAX_BYTES);
	slices(&mut parser, &units("main10_64x64_hdr10_5f.h265"));
	let sps = parser.sps(0).unwrap();
	assert_eq!((sps.bit_depth_luma_minus8, sps.bit_depth_chroma_minus8), (2, 2));
	assert!(
		sps.vui
			.as_ref()
			.unwrap()
			.video_signal
			.as_ref()
			.unwrap()
			.video_full_range_flag
	);
	assert_eq!(parser.pps(0).unwrap().qp_bd_offset_y, 12);

	let mut parser = Parser::new(MAX_BYTES);
	slices(&mut parser, &units("main_32x32_lossless_2f.h265"));
	assert!(parser.pps(0).unwrap().transquant_bypass_enabled_flag);

	// Each B slice of x265's B-frame encode predicts from both lists.
	let mut parser = Parser::new(MAX_BYTES);
	let headers = slices(&mut parser, &units("main_64x64_bframes_10f.h265"));
	assert!(
		headers
			.iter()
			.filter(|header| header.type_ == SliceType::B)
			.all(|header| header.num_pic_total_curr >= 2)
	);
	assert!(parser.vps(0).is_some());
}

/// A slice naming a parameter set the parser lacks is refused, and a changed SPS reads
/// the PPSes parsed against the old one again.
#[test]
fn parameter_sets_bind() {
	let units = units("main_64x64_bframes_10f.h265");
	let find = |kind: u8| units.iter().find(|nalu| nalu.kind() == kind).unwrap();
	let (sps, pps, idr) = (find(33), find(34), find(20));

	let mut parser = Parser::new(MAX_BYTES);
	assert_eq!(parser.parse_slice(idr).unwrap_err(), ParseError::MissingPps(0));
	assert_eq!(parser.parse_pps(pps), Ok(0));
	assert_eq!(parser.parse_slice(idr).unwrap_err(), ParseError::MissingSps(0));
	assert_eq!(parser.parse_slice(sps).unwrap_err(), ParseError::NalType(33));

	parser.parse_sps(sps).unwrap();
	let id = parser.parse_pps(pps).unwrap();
	let first = parser.pps(id).unwrap();
	let original = parser.clone();
	parser.parse_slice(idr).unwrap();
	// Even an identical SPS defers re-reading the PPS until a slice needs it.
	parser.parse_sps(sps).unwrap();
	assert!(parser.pps(id).is_none());
	parser.parse_slice(idr).unwrap();
	assert_eq!(parser.pps(0).unwrap(), first);

	// A different SPS of the same id rebinds it.
	parser.parse_sps(&Nalu::new(vectors::SPS, MAX_BYTES).unwrap()).unwrap();
	assert!(parser.pps(id).is_none());
	// The 64x64 picture's header happens to read against the 1280x720 SPS too.
	parser.parse_slice(idr).unwrap();
	let rebound = parser.pps(0).unwrap();
	assert!(!Arc::ptr_eq(&first, &rebound));
	assert_eq!(
		parser
			.sps(rebound.seq_parameter_set_id)
			.unwrap()
			.pic_width_in_luma_samples,
		1280
	);
	assert_eq!(
		original
			.sps(first.seq_parameter_set_id)
			.unwrap()
			.pic_width_in_luma_samples,
		64
	);
	let staged_sps = parser.sps(0).unwrap();
	let staged_pps = parser.pps(0).unwrap();
	let staged = parser.clone();
	assert!(Arc::ptr_eq(&staged_sps, &staged.sps(0).unwrap()));
	assert!(Arc::ptr_eq(&staged_pps, &staged.pps(0).unwrap()));
	// A write detaches only the staging table. The clone keeps both old Arcs.
	parser.parse_sps(sps).unwrap();
	assert!(Arc::ptr_eq(&staged_sps, &staged.sps(0).unwrap()));
	assert!(Arc::ptr_eq(&staged_pps, &staged.pps(0).unwrap()));
}

/// On a PPS error both case drivers record the lookup of PPS 0. Two equally
/// short PPSs fail with Eof, but only the one with a readable id evicts it.
#[test]
fn case_parsers_only_report_a_current_pps() {
	let start = &[0, 0, 1][..];
	let initial = [start, vectors::SPS, start, vectors::PPS].concat();
	let repeated = [start, vectors::SPS].concat();
	let damaged = [start, vectors::SPS, &[0, 0, 0, 0xff]].concat();
	for (update, visible) in [(&[][..], true), (&repeated[..], false), (&damaged[..], false)] {
		let probe = |byte| [&initial[..], update, start, &[0x44, 1, byte]].concat();
		let unknown_id = probe(0x01);
		let id_zero = probe(0x80);
		for run in [rust_stream_cases, stream_cases] {
			assert_eq!(run(&unknown_id) != run(&id_zero), visible);
		}
	}
}

/// A PPS before its SPS waits for it, and reads as it does after it.
#[test]
fn pps_before_its_sps() {
	let units = units("main_64x64_bframes_10f.h265");
	let find = |kind: u8| *units.iter().find(|nalu| nalu.kind() == kind).unwrap();
	let (sps, pps, idr) = (find(33), find(34), find(20));
	let mut ordered = Parser::new(MAX_BYTES);
	ordered.parse_sps(&sps).unwrap();
	ordered.parse_pps(&pps).unwrap();
	let expected = (ordered.pps(0), ordered.parse_slice(&idr));
	assert!(expected.0.is_some() && expected.1.is_ok());

	let mut parser = Parser::new(MAX_BYTES);
	match parser.parse(pps.data()).unwrap() {
		Unit::PendingPps { id, sps_id, nalu } => assert_eq!((id, sps_id, nalu.data()), (0, 0, pps.data())),
		_ => panic!("the PPS waits for its SPS"),
	}
	assert!(parser.pps(0).is_none());
	assert_eq!(parser.parse_slice(&idr).unwrap_err(), ParseError::MissingSps(0));
	// An SPS of another id leaves it waiting.
	let other = synthetic(&[&HEAD[..7], &[Ue(3)], &HEAD[8..], BLOCKS, &[U(1, 0)], END]);
	assert_eq!(parser.parse_sps(&Nalu::new(&other, MAX_BYTES).unwrap()), Ok(3));
	assert!(parser.pps(0).is_none());
	let waiting = parser.clone();

	assert_eq!(parser.parse_sps(&sps), Ok(0));
	assert_eq!((parser.pps(0), parser.parse_slice(&idr)), expected);
	assert!(waiting.pps(0).is_none());
	assert!(matches!(parser.parse(pps.data()), Ok(Unit::Pps { .. })));
}

/// A PPS that is malformed against the SPS it waited for is dropped, and the SPS stays.
#[test]
fn malformed_pending_pps() {
	let units = units("main_64x64_bframes_10f.h265");
	let find = |kind: u8| *units.iter().find(|nalu| nalu.kind() == kind).unwrap();
	let (sps, pps, idr) = (find(33), find(34), find(20));

	// Both of its ids read, but it ends inside its other fields.
	let short = Nalu::new(&pps.data()[..3], MAX_BYTES).unwrap();
	let mut parser = Parser::new(MAX_BYTES);
	assert_eq!(parser.parse_pps(&short), Ok(0));
	assert_eq!(parser.parse_sps(&sps), Ok(0));
	assert!(parser.sps(0).is_some() && parser.pps(0).is_none());
	assert_eq!(parser.parse_slice(&idr).unwrap_err(), ParseError::MissingPps(0));
	// After the SPS it is refused at once.
	assert!(parser.parse_pps(&short).is_err());
	parser.parse_pps(&pps).unwrap();
	parser.parse_slice(&idr).unwrap();

	// A forbidden byte sequence is refused before the SPS comes, and removes what waited.
	let damaged = [pps.data(), &[0, 0, 0, 0xff]].concat();
	let mut parser = Parser::new(MAX_BYTES);
	parser.parse_pps(&pps).unwrap();
	assert!(parser.parse_pps(&Nalu::new(&damaged, MAX_BYTES).unwrap()).is_err());
	parser.parse_sps(&sps).unwrap();
	assert_eq!(parser.parse_slice(&idr).unwrap_err(), ParseError::MissingPps(0));
}

/// PPSs that wait together hold no more bytes than one NAL unit may.
#[test]
fn pending_pps_budget() {
	const LIMIT: usize = 100;
	// PPS `id` of SPS 0, with a payload of `len` bytes.
	let pps = |id: u32, len: usize| {
		let mut payload = rbsp(&[&[Ue(id), Ue(0)]]).0;
		payload.resize(len, 0xff);
		[&[0x44, 0x01][..], &payload].concat()
	};
	let mut parser = Parser::new(LIMIT);
	let mut parse = |id, len| parser.parse_pps(&Nalu::new(&pps(id, len), LIMIT).unwrap());
	assert_eq!(parse(0, 60), Ok(0));
	assert_eq!(parse(1, 40), Ok(1));
	assert_eq!(parse(2, 4), Err(ParseError::Budget));
	// One that replaces another frees its bytes, and a refused one leaves none.
	assert_eq!(parse(0, 60), Ok(0));
	assert_eq!(parse(0, 61), Err(ParseError::Budget));
	assert_eq!(parse(2, 60), Ok(2));
}

#[test]
fn pps_survives_an_incompatible_sps() {
	let units = units("main_64x64_bframes_10f.h265");
	let find = |kind: u8| units.iter().find(|nalu| nalu.kind() == kind).unwrap();
	let (sps, pps, idr) = (find(33), find(34), find(20));
	let mut parser = Parser::new(MAX_BYTES);
	assert_eq!(parser.parse_sps(sps).unwrap(), 0);
	assert_eq!(parser.parse_pps(pps).unwrap(), 0);
	let stored = parser.pps(0).unwrap();
	let header = parser.parse_slice(idr).unwrap();

	// With both minimum and maximum coding blocks 16x16, the only valid QP delta depth is 0.
	assert_eq!(stored.diff_cu_qp_delta_depth, Some(1));
	let incompatible = synthetic(&[HEAD, &[Ue(1), Ue(0)], &BLOCKS[2..], &[U(1, 0)], END]);
	assert_eq!(
		parser.parse_sps(&Nalu::new(&incompatible, MAX_BYTES).unwrap()).unwrap(),
		0
	);
	for _ in 0..2 {
		assert!(parser.pps(0).is_none());
		assert_eq!(parser.parse_slice(idr).unwrap_err(), ParseError::Range(1, 0, 0));
	}
	assert!(parser.pps(0).is_none());

	parser.parse_sps(sps).unwrap();
	assert_eq!(parser.parse_slice(idr).unwrap(), header);
	assert_eq!(parser.pps(0), Some(stored));
}

/// A forbidden byte sequence (7.4.1) after a parameter set's id still removes the stored set of
/// that id, and one in a slice's data leaves its header readable.
#[test]
fn damage_after_the_syntax_it_needs() {
	let units = units("main_64x64_bframes_10f.h265");
	let find = |kind: u8| units.iter().find(|nalu| nalu.kind() == kind).unwrap();
	let (sps, pps, idr) = (find(33), find(34), find(20));
	let damaged = |nalu: &Nalu| [nalu.data(), &[0, 0, 0, 0xff]].concat();

	let mut parser = Parser::new(MAX_BYTES);
	parser.parse_sps(sps).unwrap();
	parser.parse_pps(pps).unwrap();
	let header = parser.parse_slice(idr).unwrap();
	let slice = damaged(idr);
	assert_eq!(
		parser.parse_slice(&Nalu::new(&slice, MAX_BYTES).unwrap()).unwrap(),
		header
	);

	let bad_sps = damaged(sps);
	let bad_sps = Nalu::new(&bad_sps, MAX_BYTES).unwrap();
	assert_eq!(Sps::peek_id(&bad_sps).unwrap(), 0);
	assert!(parser.parse_sps(&bad_sps).is_err());
	assert!(parser.sps(0).is_none());
	assert!(parser.pps(0).is_none());
	assert_eq!(parser.parse_slice(idr).unwrap_err(), ParseError::MissingSps(0));
	// The syntax survives, but the PPS is visible only after a successful re-read.
	parser.parse_sps(sps).unwrap();
	assert!(parser.pps(0).is_none());
	assert_eq!(parser.parse_slice(idr).unwrap(), header);
	assert!(parser.pps(0).is_some());

	let bad_pps = damaged(pps);
	let bad_pps = Nalu::new(&bad_pps, MAX_BYTES).unwrap();
	assert_eq!(Pps::peek_id(&bad_pps).unwrap(), 0);
	assert!(parser.parse_pps(&bad_pps).is_err());
	assert!(parser.pps(0).is_none());
	assert_eq!(parser.parse_slice(idr).unwrap_err(), ParseError::MissingPps(0));
}

#[test]
fn unrelated_or_unidentifiable_units_replace_nothing() {
	let mut parser = Parser::new(MAX_BYTES);
	let vps = Nalu::new(vectors::VPS, MAX_BYTES).unwrap();
	let sps = Nalu::new(vectors::SPS, MAX_BYTES).unwrap();
	let pps = Nalu::new(vectors::PPS, MAX_BYTES).unwrap();
	parser.parse_vps(&vps).unwrap();
	parser.parse_sps(&sps).unwrap();
	parser.parse_pps(&pps).unwrap();

	assert_eq!(parser.parse_vps(&sps), Err(ParseError::NalType(33)));
	assert_eq!(parser.parse_sps(&pps), Err(ParseError::NalType(34)));
	assert_eq!(parser.parse_pps(&sps), Err(ParseError::NalType(33)));
	let short_sps = Nalu::new(&vectors::SPS[..3], MAX_BYTES).unwrap();
	let short_pps = Nalu::new(&vectors::PPS[..2], MAX_BYTES).unwrap();
	assert!(Sps::peek_id(&short_sps).is_err());
	assert!(Pps::peek_id(&short_pps).is_err());
	assert!(parser.parse_sps(&short_sps).is_err());
	assert!(parser.parse_pps(&short_pps).is_err());

	let mut other_sps = vectors::SPS.to_vec();
	let mut other_pps = vectors::PPS.to_vec();
	other_sps[1] |= 8;
	other_pps[1] |= 8;
	let other_sps = Nalu::new(&other_sps, MAX_BYTES).unwrap();
	let other_pps = Nalu::new(&other_pps, MAX_BYTES).unwrap();
	assert_eq!(Sps::peek_id(&other_sps).unwrap(), 0);
	assert_eq!(Pps::peek_id(&other_pps).unwrap(), 0);
	assert!(matches!(parser.parse_sps(&other_sps), Err(ParseError::Unsupported(_))));
	assert!(matches!(parser.parse_pps(&other_pps), Err(ParseError::Unsupported(_))));
	assert!(parser.vps(0).is_some());
	assert!(parser.sps(0).is_some());
	assert!(parser.pps(0).is_some());
}

/// A slice header must end where its slice data begins: dropping the data, or truncating the
/// header, is refused.
#[test]
fn truncated_slices_are_refused() {
	let units = units("main_64x64_bframes_10f.h265");
	let mut parser = Parser::new(MAX_BYTES);
	for nalu in &units {
		match nalu.kind() {
			33 => {
				parser.parse_sps(nalu).unwrap();
			}
			34 => {
				parser.parse_pps(nalu).unwrap();
			}
			_ if nalu.is_slice() => {
				let header = parser.parse_slice(nalu).unwrap();
				let header_bytes =
					(header.header_bit_size as usize).div_ceil(8) + header.n_emulation_prevention_bytes as usize;
				for len in 0..=header_bytes {
					let short = Nalu::new(&nalu.data()[..len], MAX_BYTES);
					assert!(short.and_then(|nalu| parser.parse_slice(&nalu)).is_err());
				}
			}
			_ => {}
		}
	}
}

/// The parser unescapes 256 bytes of a slice first and more only when its header needs them. Headers
/// that end around there read the same, and still need slice data after them.
#[test]
fn long_slice_headers_are_read_whole() {
	let mut parser = Parser::new(MAX_BYTES);
	let sps = synthetic(&[HEAD, BLOCKS, &[U(1, 0)], END]);
	parser.parse_sps(&Nalu::new(&sps, MAX_BYTES).unwrap()).unwrap();
	let mut pps = synthetic(&[&[
		Ue(0),    // pps_pic_parameter_set_id
		Ue(0),    // pps_seq_parameter_set_id
		U(7, 0),  // dependent slices, output flag, extra bits, sign hiding, cabac_init
		Ue(0),    // num_ref_idx_l0_default_active_minus1
		Ue(0),    // num_ref_idx_l1_default_active_minus1
		Ue(0),    // init_qp_minus26
		U(3, 0),  // constrained intra, transform skip, cu_qp_delta
		Ue(0),    // pps_cb_qp_offset
		Ue(0),    // pps_cr_qp_offset
		U(10, 0), // slice chroma offsets through lists_modification_present_flag
		Ue(0),    // log2_parallel_merge_level_minus2
		U(1, 1),  // slice_segment_header_extension_present_flag
		U(1, 0),  // pps_extension_present_flag
	]]);
	pps[0] = 34 << 1;
	parser.parse_pps(&Nalu::new(&pps, MAX_BYTES).unwrap()).unwrap();

	for length in 240..=256_u32 {
		// The first segment of an IDR picture: PPS 0, slice_type I, slice_qp_delta 0, then
		// slice_segment_header_extension_length and its bytes.
		let mut fields = vec![U(2, 2), Ue(0), Ue(2), Ue(0), Ue(length)];
		fields.extend((0..length).map(|_| U(8, 0xaa)));
		let mut slice = synthetic(&[&fields]);
		slice[0] = 20 << 1;
		let whole = 8 * slice.len() as u32;
		// The bit that ends the unit is not data.
		for end in [&[][..], &[0x80]] {
			assert_eq!(
				parser.parse_slice(&Nalu::new(&[&slice, end].concat(), MAX_BYTES).unwrap()),
				Err(ParseError::Invalid("slice segment header without slice data")),
				"{length}"
			);
		}
		slice.push(0xc0);
		let header = parser.parse_slice(&Nalu::new(&slice, MAX_BYTES).unwrap()).unwrap();
		assert_eq!(header.header_bit_size, whole, "{length}");
	}
}

/// As in parser.rt, slice parsing starts with a 256-byte prefix and doubles it as needed.
const PREFIX: usize = 256;

/// 128 by 256 CTBs, with wavefront entry points and a slice header extension.
fn sets(max_bytes: usize) -> Parser {
	let mut parser = Parser::new(max_bytes);
	let sps = synthetic(&[
		&[U(8, 1), U(64, 0), U(24, 0), U(8, 186)], // level 6.2
		&[Ue(0), Ue(0), Ue(4096), Ue(8192), U(1, 0)],
		&[Ue(0), Ue(0), Ue(0), U(1, 0), Ue(5), Ue(0), Ue(0)],
		&[Ue(0), Ue(2), Ue(0), Ue(0), Ue(0), Ue(0)], // 32x32 CTBs
		&[U(1, 0)],
		END,
	]);
	let mut pps = synthetic(&[&[
		Ue(0),
		Ue(0),
		U(7, 0),
		Ue(0),
		Ue(0),
		Ue(0),
		U(3, 0),
		Ue(0),
		Ue(0),
		U(6, 1), // no tiles, entropy_coding_sync_enabled_flag
		U(4, 0),
		Ue(0),
		U(2, 2), // slice_segment_header_extension_present_flag, no PPS extension
	]]);
	pps[0] = 34 << 1;
	assert_eq!(parser.parse_sps(&Nalu::new(&sps, MAX_BYTES).unwrap()), Ok(0));
	assert_eq!(parser.parse_pps(&Nalu::new(&pps, MAX_BYTES).unwrap()), Ok(0));
	parser
}

/// An unescaped IDR header and the bit offset where byte alignment begins.
fn header(entry_points: &[u32], extension: &[u8]) -> (Vec<u8>, usize) {
	let mut fields = vec![U(2, 2), Ue(0), Ue(2), Ue(0), Ue(entry_points.len() as u32)];
	if !entry_points.is_empty() {
		fields.push(Ue(31));
		fields.extend(entry_points.iter().map(|&offset| U(32, offset.into())));
	}
	fields.push(Ue(extension.len() as u32));
	fields.extend(extension.iter().map(|&byte| U(8, byte.into())));
	rbsp(&[&fields])
}

/// Fill a header to exactly `length` bytes without escapes. Entry points take up whatever
/// won't fit in the extension, which is limited to 256 bytes.
fn header_of(length: usize) -> (Vec<u8>, usize) {
	let entries = vec![u32::MAX; length.saturating_sub(200) / 4];
	// Signalling a nonempty extension can take up to 16 extra bits.
	let left = length - header(&entries, &[]).0.len();
	(left - 2..=left)
		.map(|n| header(&entries, &vec![0xff; n]))
		.find(|(bytes, _)| bytes.len() == length)
		.unwrap()
}

fn parse_idr(parser: &mut Parser, payload: &[u8]) -> Result<SliceHeader, ParseError> {
	let unit = [&[19 << 1, 1], payload].concat();
	parser.parse_slice(&Nalu::new(&unit, MAX_BYTES)?)
}

/// Unescape in one pass up to the first forbidden sequence. Record the output offset of each escape.
fn unescape_whole(payload: &[u8]) -> (Vec<u8>, Vec<usize>) {
	let (mut out, mut escapes, mut zeros) = (Vec::new(), Vec::new(), 0);
	for (i, byte) in payload.iter().enumerate() {
		if zeros == 2 && *byte <= 3 {
			if *byte != 3 || payload.get(i + 1).is_some_and(|it| *it > 3) {
				break;
			}
			escapes.push(out.len());
			zeros = 0;
			continue;
		}
		out.push(*byte);
		zeros = if *byte == 0 { zeros + 1 } else { 0 };
	}
	(out, escapes)
}

/// With the syntax before the extension intact, only alignment, slice data and the
/// number of escapes can change the result. Check them without cutting the payload.
fn expected(whole: &SliceHeader, align: usize, payload: &[u8]) -> Result<SliceHeader, ParseError> {
	let end = payload.iter().rposition(|it| *it != 0).map_or(0, |it| it + 1);
	let (out, escapes) = unescape_whole(&payload[..end]);
	let Some(last) = out.get(align / 8) else {
		return Err(ParseError::Eof);
	};
	let rest = last << (align % 8);
	if rest != 0x80 {
		let one = rest & 0x80 != 0;
		return Err(ParseError::Invalid(if one {
			"alignment_bit_equal_to_zero"
		} else {
			"alignment_bit_equal_to_one"
		}));
	}
	let size = align / 8 + 1;
	let data = &out[size..];
	let mut bits = data.iter().enumerate();
	if !bits.any(|(i, it)| if i == 0 { it & 0x7f != 0 } else { *it != 0 }) {
		let missing = "slice segment header without slice data";
		return Err(ParseError::Invalid(missing));
	}
	let mut header = whole.clone();
	let before = escapes.iter().filter(|it| **it <= size);
	header.n_emulation_prevention_bytes = before.count() as u32;
	Ok(header)
}

/// Place valid escapes and forbidden runs on either side of a prefix cut, in both headers and slice data.
#[test]
fn a_cut_changes_no_answer() {
	let mut parser = sets(MAX_BYTES);
	let runs: [&[u8]; 14] = [
		&[0, 0, 0],
		&[0, 0, 1],
		&[0, 0, 2],
		&[0, 0, 3, 0],
		&[0, 0, 3, 1],
		&[0, 0, 3, 2],
		&[0, 0, 3, 3],
		&[0, 0, 3, 4],
		&[0, 0, 3, 0, 0, 3, 0, 0, 3],
		&[0, 0, 3, 0, 0, 3, 0x80],
		&[0, 0, 3, 0, 0, 0],
		&[0, 0, 0x80],
		&[0x80],
		&[0, 0x80, 0, 0],
	];
	let zeros = [0, 0, 3].repeat(PREFIX);
	let mut tails = vec![vec![], vec![0x80], vec![0xff; 600], zeros.clone()];
	for end in [&[1][..], &[4], &[0, 1], &[0, 0, 1], &[0, 0, 3, 1]] {
		tails.push([&zeros[..], end].concat());
	}
	let (mut accepted, mut rejected) = (false, false);
	let limits: &[usize] = if cfg!(miri) { &[PREFIX] } else { &[PREFIX, 2 * PREFIX] };
	for limit in limits {
		// Long before it, right around it and after it.
		for length in [
			100,
			limit - 4,
			limit - 3,
			limit - 2,
			limit - 1,
			*limit,
			limit + 1,
			limit + 40,
		] {
			let (bytes, align) = header_of(length);
			let whole = parse_idr(&mut parser, &[&bytes[..], &[0xff]].concat()).expect("a header");
			assert_eq!(whole.header_bit_size, 16 + 8 * length as u32);
			for at in limit - 4..=limit + 2 {
				for run in runs {
					for (index, tail) in tails.iter().enumerate() {
						if cfg!(miri) && !(at + 7 * index + 31 * run.len() + length).is_multiple_of(151) {
							continue;
						}
						// Fill any gap after a short header with escaped zeros, then overwrite the run.
						let mut payload = bytes.clone();
						payload.extend([0, 0, 3].into_iter().cycle().take(at.saturating_sub(length)));
						payload.splice(at..payload.len().min(at + run.len()), run.iter().copied());
						payload.extend(tail);
						let result = parse_idr(&mut parser, &payload);
						assert_eq!(result, expected(&whole, align, &payload), "{payload:02x?}");
						accepted |= result.is_ok();
						rejected |= result.is_err();
					}
				}
			}
		}
	}
	assert!(accepted && rejected);
}

/// Exercise up to 255 entry points and 256 extension bytes, including escaped zero runs.
#[test]
fn a_long_header_is_read_whole() {
	let mut parser = sets(MAX_BYTES);
	for (count, length) in [(0, 0), (0, 256), (60, 0), (61, 7), (127, 0), (255, 0), (255, 256)] {
		let entries: Vec<u32> = (0..count).map(|it| it % 3 * 0x101).collect();
		let (mut bytes, align) = header(&entries, &vec![0; length]);
		let size = bytes.len();
		bytes.extend([0xff; 5000]);
		let said = parse_idr(&mut parser, &escape(&bytes)).expect("a header");
		assert_eq!(said.entry_point_offset_minus1, entries);
		assert_eq!(said.header_bit_size, 16 + 8 * size as u32);
		let escapes = escape(&bytes[..size]).len() - size;
		assert_eq!(said.n_emulation_prevention_bytes, escapes as u32);
		// The two zeros before the forbidden 02 may reach the alignment bit. With
		// no extension, replacing the last byte also removes the length code's one.
		let cut = [&escape(&bytes[..size - 1])[..], &[0, 0, 2], &[0xff; 5000]].concat();
		let error = if length == 0 {
			ParseError::Eof
		} else {
			expected(&said, align, &cut).unwrap_err()
		};
		assert_eq!(
			parse_idr(&mut parser, &cut),
			Err(error),
			"{count} entries, {length} bytes"
		);
	}
}

/// The payload exceeds a BitReader's limit, but only the prefix containing the header is needed.
#[test]
#[cfg_attr(miri, ignore = "it takes 256 MiB")]
fn a_huge_slice_has_a_header() {
	let mut parser = sets(usize::MAX);
	let mut unit = vec![19 << 1, 1];
	unit.extend(header_of(300).0);
	unit.resize(2 + 0x1000_0001, 0xff);
	let header = parser.parse_slice(&Nalu::new(&unit, usize::MAX).unwrap()).unwrap();
	assert_eq!(header.header_bit_size, 16 + 8 * 300);
}

/// A dependent slice segment takes the fields of the independent one before it.
#[test]
fn dependent_segments_inherit() {
	let units = units("main_64x64_bframes_10f.h265");
	let mut parser = Parser::new(MAX_BYTES);
	let headers = slices(&mut parser, &units);
	let independent = headers
		.iter()
		.find(|header| header.type_ == SliceType::B)
		.unwrap()
		.clone();
	let idr = units.iter().find(|nalu| nalu.kind() == 20).unwrap();
	let mut slice = parser.parse_slice(idr).unwrap();
	assert!(!slice.dependent_slice_segment_flag);

	slice.dependent_slice_segment_flag = true;
	slice.segment_address = 3;
	slice.inherit(&independent).unwrap();
	assert_eq!(slice.type_, independent.type_);
	assert_eq!(slice.segment_address, 3);
	assert_eq!(slice.pic_order_cnt_lsb, independent.pic_order_cnt_lsb);
	assert_eq!(slice.num_pic_total_curr, independent.num_pic_total_curr);
}

/// `MaxDpbSize` (A-2) shrinks as the picture fills the level's `MaxLumaPs`, from one more
/// picture when the current one is a reference, whatever the profile signalled.
#[test]
fn max_dpb_size_follows_the_level() {
	let units = units("main_64x64_bframes_10f.h265");
	let nalu = units.iter().find(|nalu| nalu.kind() == 33).unwrap();
	let mut sps = sps_from(nalu.data()).unwrap();
	sps.profile_tier_level.general_level_idc = 30;
	for (size, max) in [(9_216, 16), (18_432, 12), (27_648, 8), (36_864, 6)] {
		sps.pic_size_in_samples_y = size;
		assert_eq!(sps.max_dpb_size(), max, "{size}");
	}
	sps.profile_tier_level.general.profile_idc = 0;
	assert_eq!(sps.max_dpb_size(), 6);
	// A screen content coding profile allows the current picture as a reference, set or not.
	for idc in [9, 11] {
		sps.profile_tier_level.general.profile_idc = idc;
		assert_eq!(sps.max_dpb_size(), 7, "{idc}");
	}
	sps.profile_tier_level.general.profile_idc = 0;
	sps.profile_tier_level.general.profile_compatibility_flag[9] = true;
	assert_eq!(sps.max_dpb_size(), 7);
	sps.profile_tier_level.general.profile_compatibility_flag[9] = false;
	sps.scc = Some(SpsSccExtension {
		curr_pic_ref_enabled_flag: true,
		palette_mode_enabled_flag: false,
		palette_max_size: 0,
		delta_palette_max_predictor_size: 0,
		palette_predictor_initializers_present_flag: false,
		num_palette_predictor_initializers_minus1: 0,
		palette_predictor_initializer: [Vec::new(), Vec::new(), Vec::new()],
		motion_vector_resolution_control_idc: 0,
		intra_boundary_filtering_disabled_flag: false,
	});
	assert_eq!(sps.max_dpb_size(), 7);
}

/// A PPS without scaling list data uses its SPS's lists (7.4.3.3.1), not the defaults.
#[test]
fn a_pps_without_scaling_lists_takes_the_sps_lists() {
	let mut parser = Parser::new(MAX_BYTES);
	let sps = parser
		.parse_sps(&Nalu::new(vectors::SPS_SCALING_LIST, MAX_BYTES).unwrap())
		.unwrap();
	let sps = parser.sps(sps).unwrap();
	assert!(sps.scaling_list.is_some());
	assert_ne!(sps.scaling_list, Some(default_lists()));
	// poc-hevc.ts's PPS, which carries no scaling list data, for SPS and PPS id 0.
	let pps = parser
		.parse_pps(&Nalu::new(&[0x44, 0x01, 0xc1, 0x73, 0xd0, 0x89], MAX_BYTES).unwrap())
		.unwrap();
	let pps = parser.pps(pps).unwrap();
	assert!(!pps.scaling_list.is_some());
	assert_eq!(pps.scaling_list, None);
}

#[test]
fn scaling_lists_resolve_each_fallback() {
	let mut parser = Parser::new(MAX_BYTES);
	let sps_id = parser
		.parse_sps(&Nalu::new(vectors::SPS_SCALING_LIST, MAX_BYTES).unwrap())
		.unwrap();
	let pps_id = parser
		.parse_pps(&Nalu::new(&[0x44, 0x01, 0xc1, 0x73, 0xd0, 0x89], MAX_BYTES).unwrap())
		.unwrap();
	let mut pps = (*parser.pps(pps_id).unwrap()).clone();
	let sps = (*parser.sps(sps_id).unwrap()).clone();

	let mut disabled = sps.clone();
	disabled.scaling_list_enabled = false;
	pps.scaling_list = Some(default_lists());
	assert_eq!(pps.scaling_lists(&disabled), None);

	let custom = default_lists();
	assert_eq!(pps.scaling_lists(&sps), Some(custom));
	pps.scaling_list = None;
	assert_eq!(pps.scaling_lists(&sps), sps.scaling_list);

	let mut inferred = sps;
	inferred.scaling_list = None;
	assert_eq!(pps.scaling_lists(&inferred), Some(default_lists()));
}

/// Each kind's part in 7.4.2.4.4, and the headers that no unit may have.
#[test]
fn au_boundaries_follow_the_nal_type() {
	for kind in 0..64_u8 {
		let slice = matches!(kind, 0..=9 | 16..=21);
		let leading = matches!(kind, 32..=35 | 39 | 41..=44 | 48..=55);
		for first_slice in [false, true] {
			let third = if first_slice { 0x80 } else { 0x7f };
			let starts = if slice { first_slice } else { leading };
			assert_eq!(au_boundary(&[kind << 1, 1, third]), Ok((starts, slice)), "{kind}");
			// A higher layer stays inside its base picture's access unit, whichever byte says so.
			assert_eq!(au_boundary(&[kind << 1, 0x09, third]), Ok((false, slice)), "{kind}");
			assert_eq!(au_boundary(&[kind << 1 | 1, 1, third]), Ok((false, slice)), "{kind}");
		}
		let short = if slice {
			Err(ParseError::Eof)
		} else {
			Ok((leading, false))
		};
		assert_eq!(au_boundary(&[kind << 1, 1]), short, "{kind}");
	}
	assert_eq!(au_boundary(&[]), Err(ParseError::Eof));
	assert_eq!(au_boundary(&[2]), Err(ParseError::Eof));
	assert_eq!(
		au_boundary(&[0x82, 1, 0x80]),
		Err(ParseError::Invalid("forbidden_zero_bit"))
	);
	assert_eq!(
		au_boundary(&[2, 0, 0x80]),
		Err(ParseError::Invalid("nuh_temporal_id_plus1"))
	);
}

/// A slice header to derive picture order counts from.
pub(crate) fn poc_header() -> SliceHeader {
	slices(&mut Parser::new(MAX_BYTES), &units("main_64x64_bframes_10f.h265")).swap_remove(0)
}

fn derive(
	tracker: &PocTracker,
	kind: u8,
	temporal_id: u8,
	header: &SliceHeader,
	log2_max_lsb: u8,
) -> Result<(PocOutput, PocUpdate), ParseError> {
	let unit = [kind << 1, temporal_id + 1];
	tracker.derive(&Nalu::new(&unit, MAX_BYTES).unwrap(), header, log2_max_lsb - 4)
}

/// 8.3.1 picks the count with the coded LSB that is nearest the previous one, and later on a tie.
#[test]
fn a_picture_order_count_is_the_nearest_with_its_lsb() {
	let mut header = poc_header();
	for prev in -40..40_i64 {
		let seed = (prev.div_euclid(16) * 16, prev.rem_euclid(16));
		let tracker = PocTracker::seeded(false, false, Some(seed));
		for lsb in 0..16_u16 {
			header.pic_order_cnt_lsb = lsb;
			let (output, _) = derive(&tracker, 1, 0, &header, 4).unwrap();
			let nearest = (prev - 7..=prev + 8)
				.find(|poc| poc.rem_euclid(16) == i64::from(lsb))
				.unwrap();
			assert_eq!(output.pic_order_cnt, nearest, "{lsb} after {prev}");
			assert_eq!(output.pic_order_cnt_msb + output.slice_pic_order_cnt_lsb, nearest);
		}
	}
}

/// Counts outside 32 bits fail, and so does any state or field that no stream can give.
#[test]
fn picture_order_counts_never_overflow() {
	let mut header = poc_header();
	for (prev, lsb, expected) in [
		((512, 2), 250, Some(256 + 250)),
		((i64::from(i32::MAX) - 255, 250), 2, None),
		((i64::from(i32::MIN), 2), 250, None),
		((i64::from(i32::MAX) - 100, 100), 200, None),
		((i64::MAX, i64::MAX), 0, None),
		((i64::MIN, i64::MIN), 0, None),
		((0, i64::MAX), 0, Some(256)),
		((0, i64::MIN), 0, Some(-256)),
	] {
		header.pic_order_cnt_lsb = lsb;
		let poc = derive(&PocTracker::seeded(false, false, Some(prev)), 1, 0, &header, 8);
		assert_eq!(
			poc.ok().map(|(poc, _)| poc.pic_order_cnt),
			expected,
			"{lsb} after {prev:?}"
		);
	}
	assert_eq!(
		derive(&PocTracker::default(), 1, 0, &header, 17).err(),
		Some(ParseError::Range(13, 0, 12))
	);
}

/// `NoRaslOutputFlag`, `NoOutputOfPriorPicsFlag` and `prevTid0Pic` across a stream's events.
#[test]
fn the_poc_tracker_follows_the_stream() {
	let mut header = poc_header();
	header.pic_order_cnt_lsb = 7;
	let mut tracker = PocTracker::default();
	assert!(tracker.is_first_picture_in_bitstream() && tracker.is_first_picture_after_eos());

	// A temporal sub-layer picture doesn't hide that the CRA picture after it has nothing before it.
	let (output, update) = derive(&tracker, 1, 1, &header, 8).unwrap();
	assert!(!output.valid_for_prev_tid0_pic && !output.no_rasl_output_flag);
	assert!(
		tracker.is_first_picture_in_bitstream(),
		"deriving leaves the tracker alone"
	);
	tracker.commit(update);
	assert!(!tracker.is_first_picture_in_bitstream() && !tracker.is_first_picture_after_eos());
	let (output, update) = derive(&tracker, 21, 0, &header, 8).unwrap();
	assert!(output.no_rasl_output_flag && output.no_output_of_prior_pics_flag);
	tracker.commit(update);

	// Mid-stream, a CRA picture goes on counting. An IDR or BLA picture starts over.
	header.pic_order_cnt_lsb = 250;
	assert_eq!(derive(&tracker, 21, 0, &header, 8).unwrap().0.pic_order_cnt, -6);
	for kind in 16..=20 {
		for prior in [false, true] {
			header.no_output_of_prior_pics_flag = prior;
			let output = derive(&tracker, kind, 0, &header, 8).unwrap().0;
			assert!(output.no_rasl_output_flag);
			assert_eq!(
				(output.pic_order_cnt, output.no_output_of_prior_pics_flag),
				(250, prior)
			);
		}
	}

	// Only these become `prevTid0Pic`.
	for kind in 0..=21 {
		let valid = derive(&tracker, kind, 0, &header, 8).unwrap().0.valid_for_prev_tid0_pic;
		assert_eq!(
			valid,
			!matches!(kind, 0 | 2 | 4 | 6 | 7 | 8 | 9 | 10 | 12 | 14),
			"{kind}"
		);
		assert!(!derive(&tracker, kind, 1, &header, 8).unwrap().0.valid_for_prev_tid0_pic);
	}

	// After an end marker, a CRA picture starts over but a trailing one doesn't.
	let mut ended = tracker;
	ended.end_of_sequence();
	assert!(ended.is_first_picture_after_eos() && !ended.is_first_picture_in_bitstream());
	assert!(derive(&ended, 21, 0, &header, 8).unwrap().0.no_rasl_output_flag);
	assert!(!derive(&ended, 1, 0, &header, 8).unwrap().0.no_rasl_output_flag);
	ended = tracker;
	ended.end_of_bitstream();
	assert!(ended.is_first_picture_in_bitstream() && !ended.is_first_picture_after_eos());
	let output = derive(&ended, 21, 0, &header, 8).unwrap().0;
	assert!(output.no_rasl_output_flag && !output.no_output_of_prior_pics_flag);
	tracker.reset();
	assert!(tracker.is_first_picture_in_bitstream() && tracker.is_first_picture_after_eos());
}
