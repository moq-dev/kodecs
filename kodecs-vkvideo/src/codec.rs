//! What a stream says: its level, parameter sets, and the headers and references of each picture.
//!
//! [`kodecs_h264`] and [`kodecs_h265`] build and validate the syntax and keep the decoded picture
//! buffer. This module turns the results into the Standard Video structures a driver writes the
//! stream from.

use crate::{Codec, Config, Error, unsupported};
use ash::vk::{self, native::*};
use kodecs_h264 as h264;
use kodecs_h265 as h265;
use std::num::NonZeroU32;
use std::sync::Arc;

/// The most pictures from one IDR picture to the next. Neither `frame_num` nor the picture order
/// count then wraps within the 12 bits the shortest of them has.
pub const MAX_GOP: u32 = 4095;

const LOG2_MAX_FRAME_NUM: u8 = 12;
/// H.264 counts two fields a frame, so picture order counts need another bit.
const LOG2_MAX_POC_LSB: u8 = LOG2_MAX_FRAME_NUM + 1;
/// What a parameter set or a header with a byte of slice data stays well below.
const MAX_HEADER_BYTES: usize = 1 << 16;

const TRAIL_R: u8 = 1;
const IDR_W_RADL: u8 = 19;

pub(crate) const H264_PROFILE: StdVideoH264ProfileIdc = StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_MAIN;
pub(crate) const H265_PROFILE: StdVideoH265ProfileIdc = StdVideoH265ProfileIdc_STD_VIDEO_H265_PROFILE_IDC_MAIN;

/// Builds a Standard Video structure whose other fields are zero.
macro_rules! std_video {
	($ty:ident { $($field:ident: $value:expr),* $(,)? }) => {
		$ty {
			$($field: $value,)*
			// SAFETY: the native Standard Video structures hold only integers, bitfields, arrays, and
			// nullable raw pointers, for all of which zero is a value.
			..unsafe { std::mem::zeroed::<$ty>() }
		}
	};
}

pub(crate) use std_video;

fn headers(error: impl std::fmt::Display) -> Error {
	Error::Headers(error.to_string())
}

/// A codec level, from H.264 Annex A or H.265 Annex A's Main tier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Level {
	/// The `level_idc` the stream carries: 10 times an H.264 level, and 30 times an H.265 one.
	pub idc: u8,
	/// The level's highest bitrate, in bits per second.
	pub max_bitrate: u64,
}

/// `level_idc`, then the level's limits: the longer coded side, the picture size, the sample rate,
/// and the bitrate.
type Limits = (u8, [u64; 4]);

/// H.264 Table A-1 for the Main profile, in the order of `StdVideoH264LevelIdc` and in macroblocks:
/// the longest side (the root of 8 * `MaxFS`), `MaxFS`, `MaxMBPS`, and `MaxBR`.
const H264_LEVELS: [Limits; 19] = [
	(10, [28, 99, 1_485, 64_000]),
	(11, [56, 396, 3_000, 192_000]),
	(12, [56, 396, 6_000, 384_000]),
	(13, [56, 396, 11_880, 768_000]),
	(20, [56, 396, 11_880, 2_000_000]),
	(21, [79, 792, 19_800, 4_000_000]),
	(22, [113, 1_620, 20_250, 4_000_000]),
	(30, [113, 1_620, 40_500, 10_000_000]),
	(31, [169, 3_600, 108_000, 14_000_000]),
	(32, [202, 5_120, 216_000, 20_000_000]),
	(40, [256, 8_192, 245_760, 20_000_000]),
	(41, [256, 8_192, 245_760, 50_000_000]),
	(42, [263, 8_704, 522_240, 50_000_000]),
	(50, [420, 22_080, 589_824, 135_000_000]),
	(51, [543, 36_864, 983_040, 240_000_000]),
	(52, [543, 36_864, 2_073_600, 240_000_000]),
	(60, [1_055, 139_264, 4_177_920, 240_000_000]),
	(61, [1_055, 139_264, 8_355_840, 480_000_000]),
	(62, [1_055, 139_264, 16_711_680, 800_000_000]),
];

/// H.265 Tables A.8 and A.9 for the Main tier, in the order of `StdVideoH265LevelIdc` and in luma
/// samples: the longest side (the root of 8 * `MaxLumaPs`), `MaxLumaPs`, `MaxLumaSr`, and `MaxBR`.
const H265_LEVELS: [Limits; 13] = [
	(30, [543, 36_864, 552_960, 128_000]),
	(60, [991, 122_880, 3_686_400, 1_500_000]),
	(63, [1_402, 245_760, 7_372_800, 3_000_000]),
	(90, [2_103, 552_960, 16_588_800, 6_000_000]),
	(93, [2_804, 983_040, 33_177_600, 10_000_000]),
	(120, [4_222, 2_228_224, 66_846_720, 12_000_000]),
	(123, [4_222, 2_228_224, 133_693_440, 20_000_000]),
	(150, [8_444, 8_912_896, 267_386_880, 25_000_000]),
	(153, [8_444, 8_912_896, 534_773_760, 40_000_000]),
	(156, [8_444, 8_912_896, 1_069_547_520, 60_000_000]),
	(180, [16_888, 35_651_584, 1_069_547_520, 60_000_000]),
	(183, [16_888, 35_651_584, 2_139_095_040, 120_000_000]),
	(186, [16_888, 35_651_584, 4_278_190_080, 240_000_000]),
];

impl Level {
	/// The lowest level covering the stream, up to the device's `max`, so that a small stream never
	/// claims one its decoders may refuse. `max` and the second result are Standard Video's
	/// numbers, which count levels from zero.
	pub(crate) fn lowest(config: &Config, coded: vk::Extent2D, max: u32) -> Result<(Self, u32), Error> {
		let (levels, unit): (&[Limits], u32) = match config.codec {
			Codec::H264 => (&H264_LEVELS, 16),
			Codec::H265 => (&H265_LEVELS, 1),
		};
		let (width, height) = (
			u64::from(coded.width.div_ceil(unit)),
			u64::from(coded.height.div_ceil(unit)),
		);
		let size = width * height;
		let rate = (u128::from(size) * u128::from(config.framerate.numerator.get()))
			.div_ceil(u128::from(config.framerate.denominator.get()));
		let need = [
			width.max(height),
			size,
			u64::try_from(rate).unwrap_or(u64::MAX),
			config.rate_control.bitrate.get(),
		];
		levels
			.iter()
			.position(|(_, limits)| limits.iter().zip(need).all(|(limit, need)| need <= *limit))
			.filter(|&level| level as u32 <= max)
			.map(|level| {
				let (idc, [.., max_bitrate]) = levels[level];
				(Self { idc, max_bitrate }, level as u32)
			})
			.ok_or_else(|| unsupported("the stream needs a higher codec level than the device encodes"))
	}
}

/// Calls `with` with the Vulkan Video profile of `codec`, which every object of a session names.
/// It heads a chain of its own that `push_next` must not extend, as that writes to the chain's tail
/// through this shared borrow. Link other structures ahead of it.
pub(crate) fn profile<T>(codec: Codec, with: impl FnOnce(&vk::VideoProfileInfoKHR<'_>) -> T) -> T {
	let mut usage = vk::VideoEncodeUsageInfoKHR::default()
		.video_usage_hints(vk::VideoEncodeUsageFlagsKHR::STREAMING)
		.tuning_mode(vk::VideoEncodeTuningModeKHR::LOW_LATENCY);
	let base = vk::VideoProfileInfoKHR::default()
		.video_codec_operation(crate::device::operation(codec))
		.chroma_subsampling(vk::VideoChromaSubsamplingFlagsKHR::TYPE_420)
		.luma_bit_depth(vk::VideoComponentBitDepthFlagsKHR::TYPE_8)
		.chroma_bit_depth(vk::VideoComponentBitDepthFlagsKHR::TYPE_8)
		.push_next(&mut usage);
	match codec {
		Codec::H264 => {
			with(&base.push_next(&mut vk::VideoEncodeH264ProfileInfoKHR::default().std_profile_idc(H264_PROFILE)))
		}
		Codec::H265 => {
			with(&base.push_next(&mut vk::VideoEncodeH265ProfileInfoKHR::default().std_profile_idc(H265_PROFILE)))
		}
	}
}

/// What the driver encodes of a codec.
pub(crate) enum Capabilities {
	H264(vk::VideoEncodeH264CapabilitiesKHR<'static>),
	H265(vk::VideoEncodeH265CapabilitiesKHR<'static>),
}

/// The part of [`Capabilities`] both codecs share.
pub(crate) struct Common {
	pub(crate) qp: (i32, i32),
	pub(crate) references: u32,
	pub(crate) requires_gop_remaining: bool,
	pub(crate) max_level: u32,
}

impl Capabilities {
	pub(crate) fn new(codec: Codec) -> Self {
		match codec {
			Codec::H264 => Self::H264(Default::default()),
			Codec::H265 => Self::H265(Default::default()),
		}
	}

	pub(crate) fn chain<'a>(&'a mut self, caps: vk::VideoCapabilitiesKHR<'a>) -> vk::VideoCapabilitiesKHR<'a> {
		match self {
			Self::H264(codec) => caps.push_next(codec),
			Self::H265(codec) => caps.push_next(codec),
		}
	}

	pub(crate) fn common(&self) -> Common {
		match self {
			Self::H264(caps) => Common {
				qp: (caps.min_qp, caps.max_qp),
				references: caps.max_p_picture_l0_reference_count,
				requires_gop_remaining: caps.requires_gop_remaining_frames != 0,
				max_level: caps.max_level_idc,
			},
			Self::H265(caps) => Common {
				qp: (caps.min_qp, caps.max_qp),
				references: caps.max_p_picture_l0_reference_count,
				requires_gop_remaining: caps.requires_gop_remaining_frames != 0,
				max_level: caps.max_level_idc,
			},
		}
	}

	/// The syntax of a stream of `config` coded at `coded`.
	pub(crate) fn stream(&self, config: &Config, coded: vk::Extent2D, level: Level) -> Result<Stream, Error> {
		match self {
			Self::H264(caps) => {
				let cabac = caps
					.std_syntax_flags
					.contains(vk::VideoEncodeH264StdFlagsKHR::ENTROPY_CODING_MODE_FLAG_SET);
				H264::new(config, coded, level, cabac).map(Stream::H264)
			}
			Self::H265(caps) => H265::new(config, coded, level, tools(caps)?).map(Stream::H265),
		}
	}
}

/// The largest coding tree and widest transforms the driver has. A driver that codes otherwise
/// overrides them in the parameter sets it returns.
pub(crate) fn tools(caps: &vk::VideoEncodeH265CapabilitiesKHR<'_>) -> Result<h265::Tools, Error> {
	use vk::VideoEncodeH265CtbSizeFlagsKHR as Ctb;
	use vk::VideoEncodeH265TransformBlockSizeFlagsKHR as Transform;
	let ctb = [(Ctb::TYPE_64, 6), (Ctb::TYPE_32, 5), (Ctb::TYPE_16, 4)]
		.into_iter()
		.find_map(|(flag, log2)| caps.ctb_sizes.contains(flag).then_some(log2));
	let transforms = [
		(Transform::TYPE_4, 2),
		(Transform::TYPE_8, 3),
		(Transform::TYPE_16, 4),
		(Transform::TYPE_32, 5),
	];
	let mut transforms = transforms
		.into_iter()
		.filter_map(|(flag, log2)| caps.transform_block_sizes.contains(flag).then_some(log2));
	let min_transform = transforms.next();
	let (Some(log2_ctb), Some(log2_min_tb)) = (ctb, min_transform) else {
		return Err(unsupported("the driver reports no H.265 block sizes"));
	};
	// RADV leaves the SPS as given, yet the RX 9070 codes only at these depths. Clamping to a shallower tree
	// silently corrupts P pictures. Device selection gates the driver too.
	if log2_ctb < log2_min_tb + 3 {
		return Err(unsupported("the H.265 transform hierarchy cannot reach depth 3"));
	}
	// Annex A allows no coding block under 8 samples, nor one as small as the least transform.
	let log2_min_cb = 3.max(log2_min_tb + 1);
	let log2_max_tb = transforms.next_back().unwrap_or(log2_min_tb).min(log2_ctb);
	Ok(h265::Tools {
		log2_min_cb,
		log2_ctb,
		log2_min_tb,
		log2_max_tb,
		depth_inter: 3,
		depth_intra: 2,
		amp: false,
		sao: false,
		temporal_mvp: false,
		transform_skip: false,
		// Rate control varies the QP within a picture.
		cu_qp_delta: true,
	})
}

/// A picture that has been, or is being, encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Coded {
	/// The layer of the DPB image holding its reconstruction.
	pub(crate) slot: u8,
	/// Pictures since the IDR picture, itself 0.
	pub(crate) number: u32,
	pub(crate) poc: i32,
}

impl Coded {
	pub(crate) fn idr(self) -> bool {
		self.number == 0
	}
}

/// The next picture of a stream.
pub(crate) struct Picture {
	pub(crate) current: Coded,
	/// What a P picture predicts from, which only an IDR picture lacks.
	pub(crate) reference: Option<Coded>,
	pub(crate) header: Header,
}

pub(crate) enum Header {
	H264(h264::SliceHeader),
	H265(Box<h265::SliceHeader>),
}

/// A stream's parameter sets and references. [`next`](Self::next) leaves it as it was, so a picture
/// that is never submitted changes nothing.
#[derive(Clone)]
pub(crate) enum Stream {
	H264(H264),
	H265(H265),
}

#[derive(Clone)]
pub(crate) struct H264 {
	pub(crate) sps: Arc<h264::Sps>,
	pub(crate) pps: Arc<h264::Pps>,
	dpb: h264::dpb::Dpb<u8>,
	poc: h264::PocTracker,
	/// `idr_pic_id` of the next IDR picture. Only consecutive ones must differ.
	idr: u16,
	number: u32,
}

#[derive(Clone)]
pub(crate) struct H265 {
	pub(crate) vps: Arc<h265::Vps>,
	pub(crate) sps: Arc<h265::Sps>,
	pub(crate) pps: Arc<h265::Pps>,
	/// Exact, where the builders hold only whole rates.
	framerate: (u32, u32),
	tools: h265::Tools,
	parser: h265::Parser,
	dpb: h265::dpb::Dpb<u8>,
	poc: h265::PocTracker,
	number: u32,
}

impl Stream {
	/// The next picture, and the stream once it is encoded.
	pub(crate) fn next(&self, idr: bool) -> Result<(Picture, Self), Error> {
		match self {
			Self::H264(stream) => stream.next(idr).map(|(picture, next)| (picture, Self::H264(next))),
			Self::H265(stream) => stream.next(idr).map(|(picture, next)| (picture, Self::H265(next))),
		}
	}

	/// Fails unless `written`, the driver's parameter sets, still say what the encoder relies on.
	pub(crate) fn verify(&self, config: &Config, written: &[u8]) -> Result<(), Error> {
		match self {
			Self::H264(stream) => stream.verify(config, written),
			Self::H265(stream) => stream.verify(config, written),
		}
	}
}

/// The layer the current picture may overwrite.
fn free_slot(reference: Option<u8>) -> u8 {
	u8::from(reference == Some(0))
}

impl H264 {
	pub(crate) fn new(config: &Config, coded: vk::Extent2D, level: Level, cabac: bool) -> Result<Self, Error> {
		let (primaries, transfer, matrix) = config.color.code_points();
		let vui = h264::Vui {
			aspect_ratio: None,
			overscan_appropriate: None,
			video_signal: Some(h264::VideoSignal {
				video_format: 5,
				full_range: config.color.full_range,
				colour: Some(h264::Colour {
					primaries,
					transfer,
					matrix,
				}),
			}),
			chroma_loc: None,
			timing: Some(h264::Timing {
				num_units_in_tick: config.framerate.denominator.get(),
				// A tick is a field's.
				time_scale: config
					.framerate
					.numerator
					.get()
					.checked_mul(2)
					.ok_or_else(|| unsupported("the frame rate's numerator does not fit H.264 timing"))?,
				fixed_frame_rate: false,
			}),
			nal_hrd: None,
			vcl_hrd: None,
			low_delay_hrd: false,
			pic_struct_present: false,
			// E.2.1's inferred values, but for what a stream without reordering needs.
			restriction: Some(h264::Restriction {
				motion_vectors_over_pic_boundaries: true,
				max_bytes_per_pic_denom: 2,
				max_bits_per_mb_denom: 1,
				log2_max_mv_length_horizontal: 16,
				log2_max_mv_length_vertical: 16,
				max_num_reorder_frames: 0,
				max_dec_frame_buffering: 1,
			}),
		};
		let mut sps = h264::SpsBuilder::new(h264::Profile::Main, h264::Level::new(level.idc))
			.log2_max_frame_num(LOG2_MAX_FRAME_NUM)
			.pic_order_cnt(h264::PicOrderCnt::Lsb {
				log2_max_lsb: LOG2_MAX_POC_LSB,
			})
			.max_num_ref_frames(1)
			.resolution(coded.width, coded.height)
			.vui(vui)
			.build()
			.map_err(headers)?;
		// The builder crops only to the next macroblock, and a driver may code more than that.
		let (right, bottom) = (coded.width - config.width.get(), coded.height - config.height.get());
		if (right, bottom) != (0, 0) {
			sps.crop = Some(h264::Crop {
				left: 0,
				right,
				top: 0,
				bottom,
			});
			let mut nal = Vec::new();
			sps.write(3, &mut nal).map_err(headers)?;
			sps = h264::Sps::parse(&nal[4..], MAX_HEADER_BYTES).map_err(headers)?;
		}
		let pps = h264::PpsBuilder::new(&sps)
			.entropy_coding_mode(cabac)
			.deblocking_filter_control_present(true)
			.build()
			.map_err(headers)?;
		let mut dpb = h264::dpb::Dpb::new(h264::dpb::Late::Refuse);
		dpb.configure(&h264::dpb::Limits::new(&sps).map_err(headers)?);
		Ok(Self {
			sps: Arc::new(sps),
			pps: Arc::new(pps),
			dpb,
			poc: h264::PocTracker::default(),
			idr: 0,
			number: 0,
		})
	}

	fn next(&self, idr: bool) -> Result<(Picture, Self), Error> {
		let mut next = self.clone();
		let number = if idr { 0 } else { self.number };
		let (nal, slice_type) = if idr {
			(
				h264::NaluHeader {
					ref_idc: 3,
					type_: h264::NaluType::SliceIdr,
				},
				h264::SliceType::I,
			)
		} else {
			(
				h264::NaluHeader {
					ref_idc: 1,
					type_: h264::NaluType::Slice,
				},
				h264::SliceType::P,
			)
		};
		let mut builder = h264::SliceHeaderBuilder::new(&self.sps, &self.pps, slice_type)
			.frame_num(number)
			.pic_order_cnt_lsb(2 * number);
		if idr {
			builder = builder.idr_pic_id(self.idr.into());
			next.idr = self.idr.wrapping_add(1);
		}
		let header = builder.build(nal).map_err(headers)?;
		let (poc, update) = self.poc.derive(nal, &header, &self.sps).map_err(headers)?;
		let poc = i32::try_from(poc.pic_order_cnt).map_err(headers)?;
		// Output order is coding order here, so what the buffer outputs is of no interest.
		let mut output = Vec::new();
		if idr {
			next.dpb.flush(&mut output);
		}
		let [list, _] = next.dpb.lists(&header, poc).map_err(headers)?;
		let reference = match list.first() {
			None => None,
			Some(Some(frame)) => Some(Coded {
				slot: *frame.handle.ok_or_else(missing)?,
				number: frame.frame_num,
				poc: frame.poc,
			}),
			Some(None) => return Err(missing()),
		};
		let current = Coded {
			slot: free_slot(reference.map(|it| it.slot)),
			number,
			poc,
		};
		let marking = header.marking.as_ref().ok_or_else(missing)?;
		let mark = next.dpb.mark(number, marking).map_err(headers)?;
		let picture = h264::dpb::Picture {
			frame_num: number,
			poc,
			mark,
		};
		next.dpb
			.store(picture, Some(current.slot), &mut output)
			.map_err(headers)?;
		next.poc.commit(update);
		next.number = number + 1;
		let picture = Picture {
			current,
			reference,
			header: Header::H264(header),
		};
		Ok((picture, next))
	}

	fn verify(&self, config: &Config, mut written: &[u8]) -> Result<(), Error> {
		let mut parser = h264::Parser::new(MAX_HEADER_BYTES);
		let (mut sps, mut pps) = (None, None);
		while let Some(unit) = parser.next(&mut written).map_err(headers)? {
			match unit {
				h264::Unit::Sps { sps: it, .. } => sps = Some(it),
				h264::Unit::Pps { pps: it, .. } => pps = Some(it),
				_ => {}
			}
		}
		let (Some(sps), Some(_)) = (sps, pps) else {
			return Err(headers("the driver returned no H.264 SPS and PPS"));
		};
		let crop = sps.crop.map_or((0, 0), |it| (it.left + it.right, it.top + it.bottom));
		let visible = (sps.width_mbs * 16 - crop.0, sps.height_mbs * 16 - crop.1);
		if visible != (config.width.get(), config.height.get())
			|| sps.log2_max_frame_num != self.sps.log2_max_frame_num
			|| sps.pic_order_cnt != self.sps.pic_order_cnt
			|| sps.max_num_ref_frames != self.sps.max_num_ref_frames
		{
			return Err(headers("the driver changed the H.264 picture size or reference syntax"));
		}
		Ok(())
	}
}

fn missing() -> Error {
	headers("a picture's reference is missing")
}

impl H265 {
	pub(crate) fn new(config: &Config, coded: vk::Extent2D, level: Level, tools: h265::Tools) -> Result<Self, Error> {
		let framerate = (config.framerate.numerator.get(), config.framerate.denominator.get());
		// The nearest whole rate, at least 1. The Standard Video structures get the exact one.
		let whole = (u64::from(framerate.0) + u64::from(framerate.1) / 2) / u64::from(framerate.1);
		let whole = NonZeroU32::new(whole as u32).unwrap_or(NonZeroU32::MIN);
		let (primaries, transfer, matrix) = config.color.code_points();
		let mut parser = h265::Parser::new(MAX_HEADER_BYTES);
		let vps = h265::VpsBuilder::new(level.idc)
			.framerate(whole)
			.build()
			.map_err(headers)?;
		let sps = h265::SpsBuilder::new(level.idc, tools)
			.resolution(coded.width, coded.height, config.width.get(), config.height.get())
			.framerate(whole)
			.colour(primaries, transfer, matrix, config.color.full_range)
			.build()
			.map_err(headers)?;
		let pps = h265::PpsBuilder::new(tools).build().map_err(headers)?;
		for nal in [&vps, &sps, &pps] {
			parser.parse(&nal.bytes()[4..]).map_err(headers)?;
		}
		let (Some(vps), Some(sps), Some(pps)) = (parser.vps(0), parser.sps(0), parser.pps(0)) else {
			return Err(headers("the H.265 parameter sets did not read back"));
		};
		let mut dpb = h265::dpb::Dpb::new();
		dpb.configure(2, &sps).map_err(headers)?;
		Ok(Self {
			vps,
			sps,
			pps,
			framerate,
			tools,
			parser,
			dpb,
			poc: h265::PocTracker::new(),
			number: 0,
		})
	}

	fn next(&self, idr: bool) -> Result<(Picture, Self), Error> {
		let mut next = self.clone();
		let number = if idr { 0 } else { self.number };
		let (nalu_type, slice_type) = if idr {
			(IDR_W_RADL, h265::SliceType::I)
		} else {
			(TRAIL_R, h265::SliceType::P)
		};
		let mut bytes = h265::SliceHeaderBuilder::new(nalu_type, slice_type, self.tools)
			.count(number)
			.build()
			.map_err(headers)?
			.into_bytes();
		// The parser requires a byte of the slice data the driver writes.
		bytes.push(0xc0);
		let h265::Unit::Slice { nalu, header, sps, .. } = next.parser.parse(&bytes[4..]).map_err(headers)? else {
			return Err(headers("the H.265 slice header did not read back"));
		};
		let (poc, update) = self
			.poc
			.derive(&nalu, &header, sps.log2_max_pic_order_cnt_lsb_minus4)
			.map_err(headers)?;
		let picture = h265::dpb::Picture {
			nalu_type,
			no_rasl_output_flag: poc.no_rasl_output_flag,
			pic_order_cnt_val: i32::try_from(poc.pic_order_cnt).map_err(headers)?,
			no_output_of_prior_pics_flag: poc.no_output_of_prior_pics_flag,
			pic_output_flag: header.pic_output_flag,
			short_term_ref_pic_set_size_bits: 0,
		};
		let (rps, _) = next.dpb.prepare_picture(picture, poc, &header, &sps).map_err(headers)?;
		let reference = if idr {
			None
		} else {
			let [list, _] = next.dpb.lists(&rps, &header).map_err(headers)?;
			let entry = list.into_iter().next().flatten().ok_or_else(missing)?;
			Some(Coded {
				slot: entry.handle,
				// A GOP's counts start at its IDR picture and step by one.
				number: u32::try_from(entry.poc).map_err(headers)?,
				poc: entry.poc,
			})
		};
		let current = Coded {
			slot: free_slot(reference.map(|it| it.slot)),
			number,
			poc: picture.pic_order_cnt_val,
		};
		next.dpb.store_picture(picture, current.slot).map_err(headers)?;
		next.poc.commit(update);
		next.number = number + 1;
		let picture = Picture {
			current,
			reference,
			header: Header::H265(Box::new(header)),
		};
		Ok((picture, next))
	}

	fn verify(&self, config: &Config, mut written: &[u8]) -> Result<(), Error> {
		let mut parser = h265::Parser::new(MAX_HEADER_BYTES);
		while parser.next(&mut written).map_err(headers)?.is_some() {}
		let (Some(_), Some(sps), Some(_)) = (parser.vps(0), parser.sps(0), parser.pps(0)) else {
			return Err(headers("the driver returned no H.265 VPS, SPS, and PPS"));
		};
		if sps.max_transform_hierarchy_depth_inter != self.sps.max_transform_hierarchy_depth_inter
			|| sps.max_transform_hierarchy_depth_intra != self.sps.max_transform_hierarchy_depth_intra
		{
			return Err(unsupported("the driver changed the verified H.265 transform depths"));
		}
		// 4:2:0 crops in pairs of samples.
		let crop = sps
			.conformance_window
			.map_or((0, 0), |it| (2 * (it.left + it.right), 2 * (it.top + it.bottom)));
		let visible = (
			u32::from(sps.pic_width_in_luma_samples) - crop.0,
			u32::from(sps.pic_height_in_luma_samples) - crop.1,
		);
		if visible != (config.width.get(), config.height.get())
			|| sps.log2_max_pic_order_cnt_lsb_minus4 != self.sps.log2_max_pic_order_cnt_lsb_minus4
			|| sps.max_dec_pic_buffering_minus1[0] < 1
			|| sps.max_num_reorder_pics[0] != 0
		{
			return Err(headers("the driver changed the H.265 picture size or reference syntax"));
		}
		Ok(())
	}
}

/// The structures for a stream's parameter sets, passed to `with` as Vulkan takes them.
impl H264 {
	pub(crate) fn sets<T>(
		&self,
		level: StdVideoH264LevelIdc,
		with: impl FnOnce(&StdVideoH264SequenceParameterSet, &StdVideoH264PictureParameterSet) -> T,
	) -> Result<T, Error> {
		let (sps, pps) = (&*self.sps, &*self.pps);
		let vui = sps.vui.as_ref().map(h264_vui);
		let h264::PicOrderCnt::Lsb { log2_max_lsb } = sps.pic_order_cnt else {
			return Err(headers("H.264 picture order counts must be type 0"));
		};
		let crop = sps.crop.unwrap_or(h264::Crop {
			left: 0,
			right: 0,
			top: 0,
			bottom: 0,
		});
		let mut set = std_video!(StdVideoH264SequenceParameterSet {
			profile_idc: H264_PROFILE,
			level_idc: level,
			chroma_format_idc: StdVideoH264ChromaFormatIdc_STD_VIDEO_H264_CHROMA_FORMAT_IDC_420,
			seq_parameter_set_id: sps.id,
			log2_max_frame_num_minus4: sps.log2_max_frame_num - 4,
			pic_order_cnt_type: StdVideoH264PocType_STD_VIDEO_H264_POC_TYPE_0,
			log2_max_pic_order_cnt_lsb_minus4: log2_max_lsb - 4,
			max_num_ref_frames: sps.max_num_ref_frames,
			pic_width_in_mbs_minus1: sps.width_mbs - 1,
			pic_height_in_map_units_minus1: sps.height_mbs - 1,
			// `Crop` is in luma samples, and the syntax in pairs of them.
			frame_crop_left_offset: crop.left / 2,
			frame_crop_right_offset: crop.right / 2,
			frame_crop_top_offset: crop.top / 2,
			frame_crop_bottom_offset: crop.bottom / 2,
			pSequenceParameterSetVui: vui.as_ref().map_or(std::ptr::null(), std::ptr::from_ref),
		});
		set.flags.set_frame_mbs_only_flag(sps.frame_mbs_only.into());
		set.flags.set_direct_8x8_inference_flag(sps.direct_8x8_inference.into());
		set.flags.set_frame_cropping_flag(sps.crop.is_some().into());
		set.flags.set_vui_parameters_present_flag(vui.is_some().into());
		let mut picture = std_video!(StdVideoH264PictureParameterSet {
			seq_parameter_set_id: pps.sps_id,
			pic_parameter_set_id: pps.id,
			num_ref_idx_l0_default_active_minus1: pps.num_ref_idx_l0_default_active - 1,
			num_ref_idx_l1_default_active_minus1: pps.num_ref_idx_l1_default_active - 1,
			pic_init_qp_minus26: (pps.pic_init_qp - 26) as i8,
			pic_init_qs_minus26: (pps.pic_init_qs - 26) as i8,
			chroma_qp_index_offset: pps.chroma_qp_index_offset as i8,
			second_chroma_qp_index_offset: pps.second_chroma_qp_index_offset as i8,
		});
		picture
			.flags
			.set_entropy_coding_mode_flag(pps.entropy_coding_mode.into());
		picture
			.flags
			.set_deblocking_filter_control_present_flag(pps.deblocking_filter_control_present.into());
		Ok(with(&set, &picture))
	}
}

fn h264_vui(vui: &h264::Vui) -> StdVideoH264SequenceParameterSetVui {
	let mut std = std_video!(StdVideoH264SequenceParameterSetVui {});
	if let Some(signal) = vui.video_signal {
		std.video_format = signal.video_format;
		std.flags.set_video_signal_type_present_flag(1);
		std.flags.set_video_full_range_flag(signal.full_range.into());
		if let Some(colour) = signal.colour {
			std.colour_primaries = colour.primaries;
			std.transfer_characteristics = colour.transfer;
			std.matrix_coefficients = colour.matrix;
			std.flags.set_color_description_present_flag(1);
		}
	}
	if let Some(timing) = vui.timing {
		std.num_units_in_tick = timing.num_units_in_tick;
		std.time_scale = timing.time_scale;
		std.flags.set_timing_info_present_flag(1);
		std.flags.set_fixed_frame_rate_flag(timing.fixed_frame_rate.into());
	}
	if let Some(restriction) = vui.restriction {
		std.max_num_reorder_frames = restriction.max_num_reorder_frames;
		std.max_dec_frame_buffering = restriction.max_dec_frame_buffering;
		std.flags.set_bitstream_restriction_flag(1);
	}
	std
}

impl H265 {
	pub(crate) fn sets<T>(
		&self,
		level: StdVideoH265LevelIdc,
		with: impl FnOnce(
			&StdVideoH265VideoParameterSet,
			&StdVideoH265SequenceParameterSet,
			&StdVideoH265PictureParameterSet,
		) -> T,
	) -> T {
		let (vps, sps) = (&*self.vps, &*self.sps);
		let general = &sps.profile_tier_level.general;
		let mut profile = std_video!(StdVideoH265ProfileTierLevel {
			general_profile_idc: H265_PROFILE,
			general_level_idc: level,
		});
		let flags = &mut profile.flags;
		flags.set_general_tier_flag(general.tier_flag.into());
		flags.set_general_progressive_source_flag(general.progressive_source_flag.into());
		flags.set_general_interlaced_source_flag(general.interlaced_source_flag.into());
		flags.set_general_non_packed_constraint_flag(general.non_packed_constraint_flag.into());
		flags.set_general_frame_only_constraint_flag(general.frame_only_constraint_flag.into());
		let buffering = StdVideoH265DecPicBufMgr {
			max_latency_increase_plus1: sps.max_latency_increase_plus1,
			max_dec_pic_buffering_minus1: sps.max_dec_pic_buffering_minus1,
			max_num_reorder_pics: sps.max_num_reorder_pics,
		};
		let (num, den) = self.framerate;
		let mut video = std_video!(StdVideoH265VideoParameterSet {
			vps_video_parameter_set_id: vps.video_parameter_set_id,
			vps_max_sub_layers_minus1: vps.max_sub_layers_minus1,
			pDecPicBufMgr: &buffering,
			pProfileTierLevel: &profile,
		});
		video
			.flags
			.set_vps_temporal_id_nesting_flag(vps.temporal_id_nesting_flag.into());
		video
			.flags
			.set_vps_sub_layer_ordering_info_present_flag(vps.sub_layer_ordering_info_present_flag.into());
		if let Some(timing) = vps.timing {
			video.vps_num_units_in_tick = den;
			video.vps_time_scale = num;
			video.vps_num_ticks_poc_diff_one_minus1 = timing.num_ticks_poc_diff_one_minus1;
			video.flags.set_vps_timing_info_present_flag(1);
			video
				.flags
				.set_vps_poc_proportional_to_timing_flag(timing.poc_proportional_to_timing_flag.into());
		}
		let vui = sps.vui.as_ref().map(|vui| h265_vui(vui, self.framerate));
		let mut set = std_video!(StdVideoH265SequenceParameterSet {
			chroma_format_idc: StdVideoH265ChromaFormatIdc_STD_VIDEO_H265_CHROMA_FORMAT_IDC_420,
			pic_width_in_luma_samples: sps.pic_width_in_luma_samples.into(),
			pic_height_in_luma_samples: sps.pic_height_in_luma_samples.into(),
			sps_video_parameter_set_id: sps.video_parameter_set_id,
			sps_max_sub_layers_minus1: sps.max_sub_layers_minus1,
			sps_seq_parameter_set_id: sps.seq_parameter_set_id,
			log2_max_pic_order_cnt_lsb_minus4: sps.log2_max_pic_order_cnt_lsb_minus4,
			log2_min_luma_coding_block_size_minus3: sps.log2_min_luma_coding_block_size_minus3,
			log2_diff_max_min_luma_coding_block_size: sps.log2_diff_max_min_luma_coding_block_size,
			log2_min_luma_transform_block_size_minus2: sps.log2_min_luma_transform_block_size_minus2,
			log2_diff_max_min_luma_transform_block_size: sps.log2_diff_max_min_luma_transform_block_size,
			max_transform_hierarchy_depth_inter: sps.max_transform_hierarchy_depth_inter,
			max_transform_hierarchy_depth_intra: sps.max_transform_hierarchy_depth_intra,
			pProfileTierLevel: &profile,
			pDecPicBufMgr: &buffering,
			pSequenceParameterSetVui: vui.as_ref().map_or(std::ptr::null(), std::ptr::from_ref),
		});
		if let Some(window) = sps.conformance_window {
			// Both are in chroma samples.
			set.conf_win_left_offset = window.left;
			set.conf_win_right_offset = window.right;
			set.conf_win_top_offset = window.top;
			set.conf_win_bottom_offset = window.bottom;
			set.flags.set_conformance_window_flag(1);
		}
		let flags = &mut set.flags;
		flags.set_sps_temporal_id_nesting_flag(sps.temporal_id_nesting_flag.into());
		flags.set_sps_sub_layer_ordering_info_present_flag(sps.sub_layer_ordering_info_present_flag.into());
		flags.set_amp_enabled_flag(sps.amp_enabled_flag.into());
		flags.set_sample_adaptive_offset_enabled_flag(sps.sample_adaptive_offset_enabled_flag.into());
		flags.set_sps_temporal_mvp_enabled_flag(sps.temporal_mvp_enabled_flag.into());
		flags.set_strong_intra_smoothing_enabled_flag(sps.strong_intra_smoothing_enabled_flag.into());
		flags.set_vui_parameters_present_flag(vui.is_some().into());
		with(&video, &set, &h265_pps(&self.pps, vps.video_parameter_set_id))
	}
}

fn h265_pps(pps: &h265::Pps, vps_id: u8) -> StdVideoH265PictureParameterSet {
	let mut std = std_video!(StdVideoH265PictureParameterSet {
		pps_pic_parameter_set_id: pps.pic_parameter_set_id,
		pps_seq_parameter_set_id: pps.seq_parameter_set_id,
		sps_video_parameter_set_id: vps_id,
		num_extra_slice_header_bits: pps.num_extra_slice_header_bits,
		num_ref_idx_l0_default_active_minus1: pps.num_ref_idx_l0_default_active_minus1,
		num_ref_idx_l1_default_active_minus1: pps.num_ref_idx_l1_default_active_minus1,
		init_qp_minus26: pps.init_qp_minus26,
		diff_cu_qp_delta_depth: pps.diff_cu_qp_delta_depth.unwrap_or(0),
		pps_cb_qp_offset: pps.cb_qp_offset,
		pps_cr_qp_offset: pps.cr_qp_offset,
		log2_parallel_merge_level_minus2: pps.log2_parallel_merge_level_minus2,
	});
	let flags = &mut std.flags;
	flags.set_sign_data_hiding_enabled_flag(pps.sign_data_hiding_enabled_flag.into());
	flags.set_cabac_init_present_flag(pps.cabac_init_present_flag.into());
	flags.set_constrained_intra_pred_flag(pps.constrained_intra_pred_flag.into());
	flags.set_transform_skip_enabled_flag(pps.transform_skip_enabled_flag.into());
	flags.set_cu_qp_delta_enabled_flag(pps.diff_cu_qp_delta_depth.is_some().into());
	flags.set_pps_loop_filter_across_slices_enabled_flag(pps.loop_filter_across_slices_enabled_flag.into());
	std
}

fn h265_vui(vui: &h265::Vui, (num, den): (u32, u32)) -> StdVideoH265SequenceParameterSetVui {
	let mut std = std_video!(StdVideoH265SequenceParameterSetVui {});
	if let Some(signal) = vui.video_signal {
		std.video_format = signal.video_format;
		std.colour_primaries = signal.colour_primaries;
		std.transfer_characteristics = signal.transfer_characteristics;
		std.matrix_coeffs = signal.matrix_coeffs;
		std.flags.set_video_signal_type_present_flag(1);
		std.flags.set_video_full_range_flag(signal.video_full_range_flag.into());
		std.flags
			.set_colour_description_present_flag(signal.colour_description_present_flag.into());
	}
	if let Some(timing) = vui.timing {
		std.vui_num_units_in_tick = den;
		std.vui_time_scale = num;
		std.vui_num_ticks_poc_diff_one_minus1 = timing.num_ticks_poc_diff_one_minus1;
		std.flags.set_vui_timing_info_present_flag(1);
		std.flags
			.set_vui_poc_proportional_to_timing_flag(timing.poc_proportional_to_timing_flag.into());
	}
	if let Some(restriction) = vui.bitstream_restriction {
		std.min_spatial_segmentation_idc = restriction.min_spatial_segmentation_idc;
		std.max_bytes_per_pic_denom = restriction.max_bytes_per_pic_denom;
		std.max_bits_per_min_cu_denom = restriction.max_bits_per_min_cu_denom;
		std.log2_max_mv_length_horizontal = restriction.log2_max_mv_length_horizontal;
		std.log2_max_mv_length_vertical = restriction.log2_max_mv_length_vertical;
		let flags = &mut std.flags;
		flags.set_bitstream_restriction_flag(1);
		flags.set_tiles_fixed_structure_flag(restriction.tiles_fixed_structure_flag.into());
		flags.set_motion_vectors_over_pic_boundaries_flag(restriction.motion_vectors_over_pic_boundaries_flag.into());
		flags.set_restricted_ref_pic_lists_flag(restriction.restricted_ref_pic_lists_flag.into());
	}
	std
}

/// Rate control as a session begins or changes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rate {
	pub(crate) bitrate: u64,
	pub(crate) framerate: crate::FrameRate,
	pub(crate) gop: u32,
	pub(crate) qp: crate::Qp,
}

impl Rate {
	/// Calls `with` with a structure to chain into beginning or controlling a coding scope.
	pub(crate) fn control(self, codec: Codec, with: impl FnOnce(&mut vk::VideoEncodeRateControlInfoKHR<'_>)) {
		let (num, den) = (self.framerate.numerator.get(), self.framerate.denominator.get());
		let layer = vk::VideoEncodeRateControlLayerInfoKHR::default()
			.average_bitrate(self.bitrate)
			.max_bitrate(self.bitrate)
			.frame_rate_numerator(num)
			.frame_rate_denominator(den);
		// Three frames of buffer, starting two thirds full.
		let frame_ms = u32::try_from((1000 * u64::from(den)).div_ceil(num.into())).unwrap_or(u32::MAX);
		let info = vk::VideoEncodeRateControlInfoKHR::default()
			.rate_control_mode(vk::VideoEncodeRateControlModeFlagsKHR::CBR)
			.virtual_buffer_size_in_ms(frame_ms.saturating_mul(3))
			.initial_virtual_buffer_size_in_ms(frame_ms.saturating_mul(2));
		let (min, max) = (i32::from(self.qp.min()), i32::from(self.qp.max()));
		// The codec's structure extends the coding scope's rather than the rate control's, so it is
		// linked by hand. It is linked from a mutable borrow, as the caller's `push_next` writes to
		// the chain's tail.
		match codec {
			Codec::H264 => {
				let qp = |v| vk::VideoEncodeH264QpKHR::default().qp_i(v).qp_p(v).qp_b(v);
				let mut limits = vk::VideoEncodeH264RateControlLayerInfoKHR::default()
					.use_min_qp(true)
					.min_qp(qp(min))
					.use_max_qp(true)
					.max_qp(qp(max));
				let layers = [layer.push_next(&mut limits)];
				let mut gop = vk::VideoEncodeH264RateControlInfoKHR::default()
					.flags(
						vk::VideoEncodeH264RateControlFlagsKHR::REGULAR_GOP
							| vk::VideoEncodeH264RateControlFlagsKHR::REFERENCE_PATTERN_FLAT,
					)
					.gop_frame_count(self.gop)
					.idr_period(self.gop)
					.temporal_layer_count(1);
				let mut info = info.layers(&layers);
				info.p_next = std::ptr::from_mut(&mut gop).cast_const().cast();
				with(&mut info);
			}
			Codec::H265 => {
				let qp = |v| vk::VideoEncodeH265QpKHR::default().qp_i(v).qp_p(v).qp_b(v);
				let mut limits = vk::VideoEncodeH265RateControlLayerInfoKHR::default()
					.use_min_qp(true)
					.min_qp(qp(min))
					.use_max_qp(true)
					.max_qp(qp(max));
				let layers = [layer.push_next(&mut limits)];
				let mut gop = vk::VideoEncodeH265RateControlInfoKHR::default()
					.flags(
						vk::VideoEncodeH265RateControlFlagsKHR::REGULAR_GOP
							| vk::VideoEncodeH265RateControlFlagsKHR::REFERENCE_PATTERN_FLAT,
					)
					.gop_frame_count(self.gop)
					.idr_period(self.gop)
					.sub_layer_count(1);
				let mut info = info.layers(&layers);
				info.p_next = std::ptr::from_mut(&mut gop).cast_const().cast();
				with(&mut info);
			}
		}
	}
}

/// How a picture and the one it predicts from are described to the driver.
pub(crate) fn h264_reference(it: Coded) -> StdVideoEncodeH264ReferenceInfo {
	std_video!(StdVideoEncodeH264ReferenceInfo {
		primary_pic_type: h264_picture_type(it),
		FrameNum: it.number,
		PicOrderCnt: it.poc,
	})
}

fn h264_picture_type(it: Coded) -> StdVideoH264PictureType {
	if it.idr() {
		StdVideoH264PictureType_STD_VIDEO_H264_PICTURE_TYPE_IDR
	} else {
		StdVideoH264PictureType_STD_VIDEO_H264_PICTURE_TYPE_P
	}
}

/// The reference lists of an H.264 picture predicting from `reference`.
pub(crate) fn h264_lists(reference: Coded) -> StdVideoEncodeH264ReferenceListsInfo {
	let mut lists = std_video!(StdVideoEncodeH264ReferenceListsInfo {
		RefPicList0: [0xff; 32],
		RefPicList1: [0xff; 32],
	});
	lists.RefPicList0[0] = reference.slot;
	lists
}

/// The picture and slice of `header`, without its reference lists.
pub(crate) fn h264_picture(
	current: Coded,
	pps: &h264::Pps,
	header: &h264::SliceHeader,
) -> (StdVideoEncodeH264PictureInfo, StdVideoEncodeH264SliceHeader) {
	let mut info = std_video!(StdVideoEncodeH264PictureInfo {
		seq_parameter_set_id: pps.sps_id,
		pic_parameter_set_id: header.pps_id,
		idr_pic_id: header.idr_pic_id.unwrap_or(0) as u16,
		primary_pic_type: h264_picture_type(current),
		frame_num: header.frame_num,
		PicOrderCnt: current.poc,
	});
	info.flags.set_IdrPicFlag(current.idr().into());
	info.flags.set_is_reference(1);
	let slice = std_video!(StdVideoEncodeH264SliceHeader {
		first_mb_in_slice: header.first_mb_in_slice,
		slice_type: if header.slice_type == h264::SliceType::I {
			StdVideoH264SliceType_STD_VIDEO_H264_SLICE_TYPE_I
		} else {
			StdVideoH264SliceType_STD_VIDEO_H264_SLICE_TYPE_P
		},
		slice_alpha_c0_offset_div2: header.slice_alpha_c0_offset_div2 as i8,
		slice_beta_offset_div2: header.slice_beta_offset_div2 as i8,
		slice_qp_delta: (header.slice_qp - pps.pic_init_qp) as i8,
		cabac_init_idc: header.cabac_init_idc.into(),
		disable_deblocking_filter_idc: header.disable_deblocking_filter_idc.into(),
	});
	(info, slice)
}

pub(crate) fn h265_reference(it: Coded) -> StdVideoEncodeH265ReferenceInfo {
	std_video!(StdVideoEncodeH265ReferenceInfo {
		pic_type: h265_picture_type(it),
		PicOrderCntVal: it.poc,
	})
}

fn h265_picture_type(it: Coded) -> StdVideoH265PictureType {
	if it.idr() {
		StdVideoH265PictureType_STD_VIDEO_H265_PICTURE_TYPE_IDR
	} else {
		StdVideoH265PictureType_STD_VIDEO_H265_PICTURE_TYPE_P
	}
}

/// The reference lists of an H.265 picture predicting from `reference`.
pub(crate) fn h265_lists(reference: Coded) -> StdVideoEncodeH265ReferenceListsInfo {
	let mut lists = std_video!(StdVideoEncodeH265ReferenceListsInfo {
		RefPicList0: [0xff; 15],
		RefPicList1: [0xff; 15],
	});
	lists.RefPicList0[0] = reference.slot;
	lists
}

/// The short-term reference picture set a slice header carries.
pub(crate) fn h265_rps(rps: &h265::ShortTermRefPicSet) -> StdVideoH265ShortTermRefPicSet {
	let mut std = std_video!(StdVideoH265ShortTermRefPicSet {
		num_negative_pics: rps.num_negative_pics,
		num_positive_pics: rps.num_positive_pics,
	});
	let mut previous = 0;
	for i in 0..usize::from(rps.num_negative_pics) {
		// The syntax codes each as its distance past the one before it.
		std.delta_poc_s0_minus1[i] = (previous - rps.delta_poc_s0[i] - 1) as u16;
		std.used_by_curr_pic_s0_flag |= u16::from(rps.used_by_curr_pic_s0[i]) << i;
		previous = rps.delta_poc_s0[i];
	}
	std
}

/// The picture and slice of `header`, without its reference lists and picture set.
pub(crate) fn h265_picture(
	current: Coded,
	vps_id: u8,
	pps: &h265::Pps,
	header: &h265::SliceHeader,
) -> (StdVideoEncodeH265PictureInfo, StdVideoEncodeH265SliceSegmentHeader) {
	let mut info = std_video!(StdVideoEncodeH265PictureInfo {
		pic_type: h265_picture_type(current),
		sps_video_parameter_set_id: vps_id,
		pps_seq_parameter_set_id: pps.seq_parameter_set_id,
		pps_pic_parameter_set_id: header.pic_parameter_set_id,
		short_term_ref_pic_set_idx: header.short_term_ref_pic_set_idx,
		PicOrderCntVal: current.poc,
	});
	info.flags.set_is_reference(1);
	info.flags.set_IrapPicFlag(current.idr().into());
	info.flags.set_pic_output_flag(header.pic_output_flag.into());
	info.flags
		.set_no_output_of_prior_pics_flag(header.no_output_of_prior_pics_flag.into());
	info.flags
		.set_short_term_ref_pic_set_sps_flag(header.short_term_ref_pic_set_sps_flag.into());
	info.flags
		.set_slice_temporal_mvp_enabled_flag(header.temporal_mvp_enabled_flag.into());
	let mut slice = std_video!(StdVideoEncodeH265SliceSegmentHeader {
		slice_type: if header.type_ == h265::SliceType::I {
			StdVideoH265SliceType_STD_VIDEO_H265_SLICE_TYPE_I
		} else {
			StdVideoH265SliceType_STD_VIDEO_H265_SLICE_TYPE_P
		},
		slice_segment_address: header.segment_address,
		collocated_ref_idx: header.collocated_ref_idx,
		MaxNumMergeCand: 5 - header.five_minus_max_num_merge_cand,
		slice_cb_qp_offset: header.cb_qp_offset,
		slice_cr_qp_offset: header.cr_qp_offset,
		slice_beta_offset_div2: header.beta_offset_div2,
		slice_tc_offset_div2: header.tc_offset_div2,
		slice_qp_delta: header.qp_delta,
	});
	let flags = &mut slice.flags;
	flags.set_first_slice_segment_in_pic_flag(header.first_slice_segment_in_pic_flag.into());
	flags.set_slice_sao_luma_flag(header.sao_luma_flag.into());
	flags.set_slice_sao_chroma_flag(header.sao_chroma_flag.into());
	flags.set_cabac_init_flag(header.cabac_init_flag.into());
	flags.set_collocated_from_l0_flag(header.collocated_from_l0_flag.into());
	flags.set_slice_deblocking_filter_disabled_flag(header.deblocking_filter_disabled_flag.into());
	flags.set_slice_loop_filter_across_slices_enabled_flag(header.loop_filter_across_slices_enabled_flag.into());
	(info, slice)
}
