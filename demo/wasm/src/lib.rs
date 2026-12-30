//! Worker bindings. Keep codec state in WASM and pass packed samples as typed arrays.
#![forbid(unsafe_code)]

use kodecs_h264::{
	self as avc, PlaneRef, Yuv420,
	encode::{Config, Rate},
};
use kodecs_h265 as hevc;
use kodecs_opus as opus;
use std::num::NonZeroU32;
use wasm_bindgen::prelude::*;

mod mp4;

fn error(e: impl std::fmt::Display) -> JsError {
	JsError::new(&format!("{e:#}"))
}

fn incomplete(tag: u64) -> JsError {
	error(format!("picture {tag} is incomplete"))
}

#[wasm_bindgen]
pub struct Parser {
	avc: avc::Parser,
	hevc: hevc::Parser,
	pub first_mb: u32,
	pub macroblocks: u32,
	pub full_range: bool,
	pub matrix: u8,
}

#[wasm_bindgen]
impl Parser {
	#[wasm_bindgen(constructor)]
	pub fn new(budget: usize) -> Self {
		Self {
			avc: avc::Parser::new(budget),
			hevc: hevc::Parser::new(budget),
			first_mb: 0,
			macroblocks: 0,
			full_range: false,
			matrix: 2,
		}
	}

	pub fn avc(&mut self, nal: &[u8]) -> Result<String, JsError> {
		use avc::Unit;
		Ok(match self.avc.parse(nal).map_err(error)? {
			Unit::Sps { sps: s, .. } => {
				let scope = match s.check_decoder_scope() {
					Ok(()) => "Supported".to_owned(),
					Err(e) => e.to_string(),
				};
				format!(
					"SPS · {:?} · {:?}\nDecoder scope  {scope}\nID  {}\nCoded  {} × {}\nCrop  {:?}\nLuma depth  {}\nVUI  {:#?}",
					s.profile,
					s.level,
					s.id,
					s.width_mbs * 16,
					s.height_mbs * 16,
					s.crop,
					s.bit_depth_luma,
					s.vui
				)
			}
			Unit::Pps { pps: p, .. } => format!(
				"PPS · {}\nSPS ID  {}\nEntropy  {}\nInitial QP  {}\n8×8 transform  {}",
				p.id,
				p.sps_id,
				if p.entropy_coding_mode { "CABAC" } else { "CAVLC" },
				p.pic_init_qp,
				p.transform_8x8_mode
			),
			Unit::Slice { header: h, sps, .. } => {
				let signal = sps.vui.as_ref().and_then(|v| v.video_signal);
				self.matrix = signal.and_then(|s| s.colour).map_or(2, |c| c.matrix);
				self.full_range = signal.is_some_and(|s| s.full_range);
				self.first_mb = h.first_mb_in_slice;
				self.macroblocks = sps.width_mbs * sps.height_mbs;
				format!(
					"{:?} slice · QP {}\nFirst MB  {}\nPPS ID  {}\nFrame number  {}\nPOC LSB  {}\nHeader bits  {}",
					h.slice_type,
					h.slice_qp,
					h.first_mb_in_slice,
					h.pps_id,
					h.frame_num,
					h.pic_order_cnt_lsb,
					h.header_bit_size
				)
			}
			Unit::Unsupported { nal, .. } | Unit::Other { nal, .. } => format!("{:?}", nal.type_),
		})
	}

	pub fn hevc(&mut self, nal: &[u8]) -> Result<String, JsError> {
		Ok(match self.hevc.parse(nal).map_err(error)? {
			hevc::Unit::Vps { vps: v, .. } => {
				format!(
					"VPS · {}\nMax layer ID  {}\nTemporal nesting  {}",
					v.video_parameter_set_id, v.max_layer_id, v.temporal_id_nesting_flag
				)
			}
			hevc::Unit::Sps { sps: s, .. } => {
				let vui = s.vui.as_ref();
				format!(
					"SPS · {} × {}\nID  {}\nProfile IDC  {}\nLuma depth  {}\nVUI present  {}\nVUI time scale  {}\nVUI tick  {}",
					s.pic_width_in_luma_samples,
					s.pic_height_in_luma_samples,
					s.seq_parameter_set_id,
					s.profile_tier_level.general.profile_idc,
					8 + s.bit_depth_luma_minus8,
					vui.is_some(),
					vui.and_then(|v| v.timing.as_ref()).map_or(0, |v| v.time_scale),
					vui.and_then(|v| v.timing.as_ref()).map_or(0, |v| v.num_units_in_tick)
				)
			}
			hevc::Unit::Pps { pps: p, .. } => {
				format!(
					"PPS · {}\nSPS ID  {}\nTiles  {}",
					p.pic_parameter_set_id, p.seq_parameter_set_id, p.tiles.is_some()
				)
			}
			hevc::Unit::PendingPps { id, sps_id, .. } => {
				format!("PPS · {id}\nWaiting for SPS  {sps_id}")
			}
			hevc::Unit::Slice { header: h, nalu, .. } => {
				let name = if h.dependent_slice_segment_flag {
					"Dependent".to_string()
				} else {
					format!("{:?}", h.type_)
				};
				format!(
					"{name} slice · {}\nPPS ID  {}\nSegment address  {}\nFirst segment  {}",
					 hevc_name(nalu.kind()),
					h.pic_parameter_set_id,
					h.segment_address,
					h.first_slice_segment_in_pic_flag
				)
			}
			hevc::Unit::EndOfSequence { nalu }
			| hevc::Unit::EndOfBitstream { nalu }
			| hevc::Unit::Unsupported { nalu }
			| hevc::Unit::Other { nalu } => hevc_name(nalu.kind()).to_owned(),
		})
	}
}

/// Names a NAL unit type (H.265 Table 7-1).
fn hevc_name(kind: u8) -> &'static str {
	match kind {
		0 => "TRAIL_N",
		1 => "TRAIL_R",
		2 => "TSA_N",
		3 => "TSA_R",
		4 => "STSA_N",
		5 => "STSA_R",
		6 => "RADL_N",
		7 => "RADL_R",
		8 => "RASL_N",
		9 => "RASL_R",
		16 => "BLA_W_LP",
		17 => "BLA_W_RADL",
		18 => "BLA_N_LP",
		19 => "IDR_W_RADL",
		20 => "IDR_N_LP",
		21 => "CRA",
		32 => "VPS",
		33 => "SPS",
		34 => "PPS",
		35 => "AUD",
		36 => "EOS",
		37 => "EOB",
		38 => "FD",
		39 => "PREFIX_SEI",
		40 => "SUFFIX_SEI",
		48..=63 => "Unspecified",
		_ => "Reserved",
	}
}

#[wasm_bindgen]
pub struct Decoder(avc::Decoder);

#[wasm_bindgen]
pub struct Frame {
	pub width: usize,
	pub height: usize,
	pub tag: u32,
	planes: Vec<u8>,
}

#[wasm_bindgen]
impl Frame {
	pub fn i420(self) -> Vec<u8> {
		self.planes
	}
}

#[wasm_bindgen]
impl Decoder {
	#[wasm_bindgen(constructor)]
	pub fn new() -> Self {
		Self(avc::Decoder::new())
	}

	// Zero selects the whole access unit. Other values return the completed MB count at each push.
	pub fn decode(&mut self, au: &[u8], tag: u32, chunk: usize) -> Result<Vec<u32>, JsError> {
		if chunk == 0 {
			let unit = self.0.decode_access_unit(au, tag.into()).map_err(error)?;
			return match (unit.abandoned, unit.lost) {
				(Some(tag), _) => Err(incomplete(tag)),
				(None, Some(lost)) => Err(error(lost)),
				(None, None) => Ok(Vec::new()),
			};
		}
		let mut stream = au;
		let mut counts = Vec::new();
		while let Some(nal) = avc::split_annex_b(&mut stream, au.len()).map_err(error)? {
			let mut unit = self.0.unit(tag.into());
			if !matches!(nal.first().map(|b| b & 31), Some(1 | 5)) {
				unit.finish_with(nal).map_err(error)?;
			} else {
				for part in nal.chunks(chunk) {
					unit.push(part).map_err(error)?;
					counts.push(avc::internals::macroblocks_decoded(&unit) as u32);
				}
				unit.finish().map_err(error)?;
			}
		}
		Ok(counts)
	}

	pub fn flush(&mut self) -> Result<(), JsError> {
		self.0.flush().map_or(Ok(()), |tag| Err(incomplete(tag)))
	}

	pub fn next(&mut self) -> Option<Frame> {
		let picture = self.0.next_picture()?;
		let (width, height) = (picture.width(), picture.height());
		let mut planes = Vec::with_capacity(width * height * 3 / 2);
		let Yuv420 { y, cb, cr } = picture.planes();
		for p in [y, cb, cr] {
			for row in p.data.chunks(p.stride) {
				planes.extend_from_slice(&row[..p.width]);
			}
		}
		Some(Frame {
			width,
			height,
			tag: picture.tag() as u32,
			planes,
		})
	}
}

#[wasm_bindgen]
pub struct Encoder(avc::Encoder);

#[wasm_bindgen]
impl Encoder {
	#[wasm_bindgen(constructor)]
	pub fn new(width: u32, height: u32, fps: u32, max_bitrate: u32) -> Result<Self, JsError> {
		let mut config = Config::new(width, height, (fps, 1));
		config.video_signal = Some(avc::encode::Signal::LIMITED_BT709);
		// set_rate cannot exceed the initial SPS level. Select it for the entire slider.
		config.rate = Rate::Variable {
			bitrate: NonZeroU32::new(max_bitrate).ok_or_else(|| error("Zero bitrate"))?,
		};
		avc::Encoder::new(config).map(Self).map_err(error)
	}

	pub fn set_rate(&mut self, mode: &str, value: u32) -> Result<(), JsError> {
		let bitrate = || NonZeroU32::new(value).ok_or_else(|| error("Zero bitrate"));
		let rate = match mode {
			"QP" => Rate::Quantizer(value.try_into().map_err(error)?),
			"VBR" => Rate::Variable { bitrate: bitrate()? },
			"CBR" => Rate::Constant { bitrate: bitrate()? },
			_ => return Err(error("Unknown rate mode")),
		};
		self.0.set_rate(rate).map_err(error)
	}

	pub fn encode(&mut self, i420: &[u8], key: bool) -> Result<Vec<u8>, JsError> {
		let config = self.0.config();
		let (w, h) = (config.width as usize, config.height as usize);
		let n = w * h;
		if i420.len() != n * 3 / 2 {
			return Err(error("Bad I420 length"));
		}
		let plane = |offset, width, height| PlaneRef {
			data: &i420[offset..],
			stride: width,
			width,
			height,
		};
		let mut out = Vec::new();
		self.0
			.encode(
				Yuv420 {
					y: plane(0, w, h),
					cb: plane(n, w / 2, h / 2),
					cr: plane(n + n / 4, w / 2, h / 2),
				},
				key,
				&mut out,
			)
			.map_err(error)?;
		Ok(out)
	}
}

#[wasm_bindgen]
pub struct Opus {
	encoder: opus::Encoder,
	decoder: opus::Decoder,
	pub bytes: usize,
	pub toc: u8,
	pub in_dtx: bool,
	pub sent: u32,
	pub received: u32,
}

#[wasm_bindgen]
impl Opus {
	#[wasm_bindgen(constructor)]
	pub fn new() -> Result<Self, JsError> {
		let rate = opus::SampleRate::Hz48000;
		Ok(Self {
			encoder: opus::Encoder::new(rate, opus::Channels::Mono, opus::Application::Audio).map_err(error)?,
			decoder: opus::Decoder::new(rate, &opus::Mapping::mono()).map_err(error)?,
			bytes: 0,
			toc: 0,
			in_dtx: false,
			sent: 0,
			received: 0,
		})
	}

	pub fn process(&mut self, pcm: &[f32], bitrate: u32, dtx: bool, lost: bool, loss: u8) -> Result<Vec<f32>, JsError> {
		let bitrate = std::num::NonZeroU32::new(bitrate).ok_or_else(|| error("Zero Opus bitrate"))?;
		self.encoder.set_bitrate(bitrate).map_err(error)?;
		self.encoder.set_dtx(dtx);
		self.encoder.set_packet_loss_perc(loss).map_err(error)?;
		let mut packet = [0; 4000];
		self.bytes = self.encoder.encode_float(pcm, &mut packet).map_err(error)?;
		self.toc = packet[0];
		self.in_dtx = self.encoder.in_dtx();
		self.sent = self.encoder.final_range();
		let mut out = vec![0.; pcm.len()];
		let samples = if lost {
			self.decoder.conceal_float(&mut out)
		} else {
			self.decoder.decode_float(&packet[..self.bytes], &mut out)
		}
		.map_err(error)?;
		if samples != pcm.len() {
			return Err(error("Wrong Opus duration"));
		}
		self.received = self.decoder.final_range();
		Ok(out)
	}
}

/// Pairs of (header offset, body length) for views into the same input in JS.
#[wasm_bindgen]
pub fn nal_ranges(bytes: &[u8]) -> Result<Vec<usize>, JsError> {
	let mut stream = bytes;
	let mut ranges = Vec::new();
	while let Some(nal) = avc::split_annex_b(&mut stream, bytes.len()).map_err(error)? {
		if !nal.is_empty() {
			ranges.extend([nal.as_ptr() as usize - bytes.as_ptr() as usize, nal.len()]);
		}
	}
	Ok(ranges)
}
