//! Test support, enabled by the `fuzz` feature: the fuzz target body and its seeds.
//!
//! `vkvideo` covers what the crate reads that it did not write: the parameter sets a driver returns,
//! which it may have rewritten, Annex B decode streams, and caller-supplied NV12 planes.
//!
//! The body lives here rather than in `fuzz/fuzz_targets/` so the tests replay it on stable, and
//! so it can reach crate-private state. It tracks the crate's internals, so it can change in any
//! release. See `fuzz/README.md` for the workflow.

use crate::codec::{H264, H265, Stream};
use crate::{Codec, Config, Error, FrameRate, Level, Nv12Frame, RateControl, api};
use ash::vk;
use std::mem::MaybeUninit;
use std::num::{NonZeroU32, NonZeroU64};

/// One fuzz target body: it returns whether the input was accepted.
pub type Target = fn(&[u8]) -> bool;

/// Every target, keyed by the name of its `fuzz_targets/<name>.rs` shim.
pub const TARGETS: &[(&str, Target)] = &[("vkvideo", vkvideo)];

/// The visible and coded sizes of the stream whose parameter sets are checked. It crops more than a
/// macroblock.
const VISIBLE: (u32, u32) = (166, 98);
const CODED: (u32, u32) = (192, 112);

pub(crate) const TOOLS: kodecs_h265::Tools = kodecs_h265::Tools {
	log2_min_cb: 3,
	log2_ctb: 6,
	log2_min_tb: 2,
	log2_max_tb: 5,
	depth_inter: 3,
	depth_intra: 2,
	amp: false,
	sao: false,
	temporal_mvp: false,
	transform_skip: false,
	cu_qp_delta: true,
};

pub(crate) fn core_tools(tools: kodecs_h265::Tools) -> api::H265Tools {
	api::H265Tools {
		log2_min_cb: tools.log2_min_cb,
		log2_ctb: tools.log2_ctb,
		log2_min_tb: tools.log2_min_tb,
		log2_max_tb: tools.log2_max_tb,
		depth_inter: tools.depth_inter,
		depth_intra: tools.depth_intra,
		amp: tools.amp,
		sao: tools.sao,
		temporal_mvp: tools.temporal_mvp,
		transform_skip: tools.transform_skip,
		cu_qp_delta: tools.cu_qp_delta,
	}
}

/// The input's first byte picks what the rest is.
pub fn vkvideo(data: &[u8]) -> bool {
	let Some((&selector, data)) = data.split_first() else {
		return false;
	};
	match selector % if cfg!(unix) { 7 } else { 5 } {
		#[cfg(unix)]
		5 => crate::mock::fuzz_decode(Codec::H264, data),
		#[cfg(unix)]
		6 => crate::mock::fuzz_decode(Codec::H265, data),
		0 => returned(Codec::H264, data),
		1 => returned(Codec::H265, data),
		2 => rewritten(Codec::H264, data),
		3 => rewritten(Codec::H265, data),
		_ => nv12(data),
	}
}

/// Parameter sets a driver returns, which are accepted or refused whatever they hold.
fn returned(codec: Codec, written: &[u8]) -> bool {
	let (config, stream) = stream(codec, VISIBLE, CODED).expect("a valid stream");
	stream.verify(&config, written).is_ok()
}

/// Parameter sets of another valid stream are accepted exactly when it shows the same picture size.
fn rewritten(codec: Codec, data: &[u8]) -> bool {
	let &[width, height, right, bottom] = data else {
		return false;
	};
	let visible = (2 * (1 + u32::from(width)), 2 * (1 + u32::from(height)));
	let coded = (
		(visible.0 + u32::from(right)).next_multiple_of(16),
		(visible.1 + u32::from(bottom)).next_multiple_of(16),
	);
	let written = parameter_sets(codec, visible, coded).expect("parameter sets of a valid size");
	let accepted = returned(codec, &written);
	assert_eq!(accepted, visible == VISIBLE, "{visible:?} coded as {coded:?}");
	accepted
}

/// A frame of any layout is refused exactly when a sample lies past its plane, and otherwise copies
/// as [`Nv12Frame::copy_padded`] says.
fn nv12(data: &[u8]) -> bool {
	let Some((header, pixels)) = data.split_first_chunk::<8>() else {
		return false;
	};
	let [width, height, right, bottom, y_stride, uv_stride, split, huge] = header.map(usize::from);
	let (y, uv) = pixels.split_at(pixels.len() * split / 255);
	let frame = Nv12Frame {
		y,
		y_stride,
		uv,
		uv_stride,
	};
	// No size overflows the check, and none this large fits.
	let large = u32::MAX - huge as u32;
	assert!(frame.validate(large, large).is_err());
	let max = Nv12Frame {
		y_stride: usize::MAX - huge,
		uv_stride: usize::MAX - huge,
		..frame
	};
	assert!(max.validate(4, 4).is_err());

	let (width, height) = (2 * (1 + width % 32), 2 * (1 + height % 32));
	let holds = |plane: &[u8], stride: usize, rows: usize| {
		stride >= width && (0..rows).all(|row| row * stride + width <= plane.len())
	};
	let valid = frame.validate(width as u32, height as u32).is_ok();
	assert_eq!(valid, holds(y, y_stride, height) && holds(uv, uv_stride, height / 2));
	if !valid {
		return false;
	}
	let coded = (width + 2 * (right % 16), height + 2 * (bottom % 16));
	let mut out = vec![MaybeUninit::uninit(); coded.0 * coded.1 * 3 / 2];
	frame.copy_padded((width, height), coded, &mut out);
	// SAFETY: the copy initializes every byte, as Miri checks.
	let mut out = out.into_iter().map(|byte| unsafe { byte.assume_init() });
	for row in 0..coded.1 {
		for column in 0..coded.0 {
			let expected = y[row.min(height - 1) * y_stride + column.min(width - 1)];
			assert_eq!(out.next(), Some(expected), "luma {column},{row}");
		}
	}
	for row in 0..coded.1 / 2 {
		for column in 0..coded.0 {
			// The last pair of samples repeats, Cb and Cr apart.
			let column = if column < width { column } else { width - 2 + column % 2 };
			let expected = uv[row.min(height / 2 - 1) * uv_stride + column];
			assert_eq!(out.next(), Some(expected), "chroma {column},{row}");
		}
	}
	true
}

fn stream(codec: Codec, visible: (u32, u32), coded: (u32, u32)) -> Result<(Config, Stream), Error> {
	let n = |value| NonZeroU32::new(value).expect("a size above zero");
	let config = Config::new(
		codec,
		n(visible.0),
		n(visible.1),
		FrameRate::new(n(30), NonZeroU32::MIN),
		RateControl::cbr(NonZeroU64::MIN),
	)?;
	let coded = vk::Extent2D {
		width: coded.0,
		height: coded.1,
	};
	let (level, _) = Level::lowest(&config, coded, u32::MAX)?;
	let stream = match codec {
		Codec::H264 => Stream::H264(H264::new(&config, coded, level, true)?),
		Codec::H265 => Stream::H265(H265::new(&config, coded, level, core_tools(TOOLS))?),
	};
	Ok((config, stream))
}

/// Builds matching H.264 SPS and PPS via `kodecs-h264` for test/fuzz fixtures.
fn h264_sets(visible: (u32, u32), coded: (u32, u32)) -> Result<(kodecs_h264::Sps, kodecs_h264::Pps), Error> {
	let headers = |error: &dyn std::fmt::Display| Error::Headers(error.to_string());
	let n = |value| NonZeroU32::new(value).expect("a size above zero");
	let config = Config::new(
		Codec::H264,
		n(visible.0),
		n(visible.1),
		FrameRate::new(n(30), NonZeroU32::MIN),
		RateControl::cbr(NonZeroU64::MIN),
	)?;
	let coded_extent = vk::Extent2D {
		width: coded.0,
		height: coded.1,
	};
	let (level, _) = Level::lowest(&config, coded_extent, u32::MAX)?;
	// Mirror the original 30 fps BT.709 fixture, including its no-reordering restriction.
	let vui = kodecs_h264::Vui {
		aspect_ratio: None,
		overscan_appropriate: None,
		video_signal: Some(kodecs_h264::VideoSignal {
			video_format: 5,
			full_range: config.color.full_range,
			colour: Some(kodecs_h264::Colour {
				primaries: 1,
				transfer: 1,
				matrix: 1,
			}),
		}),
		chroma_loc: None,
		timing: Some(kodecs_h264::Timing {
			num_units_in_tick: config.framerate.denominator.get(),
			time_scale: 60,
			fixed_frame_rate: false,
		}),
		nal_hrd: None,
		vcl_hrd: None,
		low_delay_hrd: false,
		pic_struct_present: false,
		// E.2.1's inferred values, but for what a stream without reordering needs.
		restriction: Some(kodecs_h264::Restriction {
			motion_vectors_over_pic_boundaries: true,
			max_bytes_per_pic_denom: 2,
			max_bits_per_mb_denom: 1,
			log2_max_mv_length_horizontal: 16,
			log2_max_mv_length_vertical: 16,
			max_num_reorder_frames: 0,
			max_dec_frame_buffering: 1,
		}),
	};
	let sps = kodecs_h264::SpsBuilder::new(kodecs_h264::Profile::Main, kodecs_h264::Level::new(level.idc))
		.log2_max_frame_num(12)
		.pic_order_cnt(kodecs_h264::PicOrderCnt::Lsb { log2_max_lsb: 13 })
		.max_num_ref_frames(1)
		.resolution(coded.0, coded.1)
		.crop(kodecs_h264::Crop {
			left: 0,
			right: coded.0 - visible.0,
			top: 0,
			bottom: coded.1 - visible.1,
		})
		.vui(vui)
		.build()
		.map_err(|e| headers(&e))?;
	let pps = kodecs_h264::PpsBuilder::new(&sps)
		.entropy_coding_mode(true)
		.deblocking_filter_control_present(true)
		.build()
		.map_err(|e| headers(&e))?;
	Ok((sps, pps))
}

/// The Annex B parameter sets of a stream, as a driver would return them.
pub(crate) fn parameter_sets(codec: Codec, visible: (u32, u32), coded: (u32, u32)) -> Result<Vec<u8>, Error> {
	let headers = |error: &dyn std::fmt::Display| Error::Headers(error.to_string());
	let (config, _) = stream(codec, visible, coded)?;
	match codec {
		Codec::H264 => {
			let (sps, pps) = h264_sets(visible, coded)?;
			let mut out = Vec::new();
			sps.write(3, &mut out).map_err(|e| headers(&e))?;
			pps.write(3, &mut out).map_err(|e| headers(&e))?;
			Ok(out)
		}
		Codec::H265 => {
			let coded_extent = vk::Extent2D {
				width: coded.0,
				height: coded.1,
			};
			let (level, _) = Level::lowest(&config, coded_extent, u32::MAX)?;
			let vps = kodecs_h265::VpsBuilder::new(level.idc)
				.build()
				.map_err(|e| headers(&e))?;
			let sps = kodecs_h265::SpsBuilder::new(level.idc, TOOLS)
				.resolution(coded.0, coded.1, visible.0, visible.1)
				.build()
				.map_err(|e| headers(&e))?;
			let pps = kodecs_h265::PpsBuilder::new(TOOLS).build().map_err(|e| headers(&e))?;
			Ok([vps.into_bytes(), sps.into_bytes(), pps.into_bytes()].concat())
		}
	}
}

/// An input to start a target from.
pub struct Seed {
	/// The target it is for.
	pub target: &'static str,
	/// The input.
	pub data: Vec<u8>,
}

/// Accepted inputs that reach every branch of [`vkvideo`].
pub fn seeds() -> Vec<Seed> {
	let sets = |codec| parameter_sets(codec, VISIBLE, CODED).expect("valid parameter sets");
	let size = [(VISIBLE.0 / 2 - 1) as u8, (VISIBLE.1 / 2 - 1) as u8, 26, 14];
	// 4x4 samples, padded by 2 and 4, in strides of 5 and 6 whose last rows stop short.
	let frame: Vec<u8> = [1, 1, 1, 2, 5, 6, 170, 0].into_iter().chain(0..30).collect();
	let inputs = [
		(0, sets(Codec::H264)),
		(1, sets(Codec::H265)),
		(2, size.to_vec()),
		(3, size.to_vec()),
		(4, frame),
	];
	let inputs = inputs.into_iter();
	#[cfg(unix)]
	let inputs = inputs.chain([(5, Codec::H264), (6, Codec::H265)].map(|(id, codec)| {
		let mut stream = vec![id - 5];
		for n in 0..3 {
			let picture = decode_unit(codec, n);
			stream.extend_from_slice(&(picture.len() as u16).to_le_bytes());
			stream.extend(picture);
		}
		(id, stream)
	}));
	inputs
		.map(|(selector, data)| Seed {
			target: "vkvideo",
			data: [vec![selector], data].concat(),
		})
		.collect()
}

/// Inputs for the allocation-failure sweep. Build these before arming the allocator.
#[doc(hidden)]
pub struct OomFixture {
	codec: Codec,
	sets: Vec<u8>,
	idr: Vec<u8>,
	predicted: Vec<u8>,
}

impl OomFixture {
	#[doc(hidden)]
	pub fn new(codec: Codec) -> Self {
		Self {
			codec,
			sets: parameter_sets(codec, VISIBLE, CODED).unwrap(),
			idr: decode_unit(codec, 0),
			predicted: decode_unit(codec, 1),
		}
	}

	/// Exercises stream construction, both picture types and driver verification.
	#[doc(hidden)]
	pub fn encode(&self) -> Result<(), Error> {
		let (cfg, mut stream) = stream(self.codec, VISIBLE, CODED)?;
		let idr = stream.plan(true)?;
		stream.commit(idr);
		let _ = stream.plan(false)?;
		stream.verify(&cfg, &self.sets)
	}

	/// A failed replacement must leave the old parameter sets, DPB and POC usable.
	/// The replacement changes resolution and reuses the same parameter-set IDs.
	#[doc(hidden)]
	pub fn decode(&self, arm: impl FnOnce(), replace: bool) -> Result<(), Error> {
		macro_rules! exercise {
			($core:ty) => {{
				let mut core = <$core>::new();
				let first = core.prepare(&self.idr).unwrap().picture.unwrap();
				let _ = core.commit(first.commit).unwrap();
				arm();
				let unit = if replace { &self.sets } else { &self.predicted };
				match core.prepare(unit) {
					Err(api::DecodeError::OutOfMemory) => {
						// The failed allocation disarms the allocator. Continue the old GOP.
						let pic = core.prepare(&self.predicted).unwrap().picture.unwrap();
						assert!(pic.params.is_none());
						assert_eq!((pic.format.width, pic.format.height, pic.layer), (38, 18, 1));
						assert_eq!(pic.refs.len(), 1);
						assert_eq!(pic.refs[0].0, 0);
						let _ = core.commit(pic.commit).unwrap();
						Err(Error::OutOfMemory)
					}
					Err(other) => panic!("unexpected decode error {other:?}"),
					Ok(step) => {
						assert_eq!(step.picture.is_none(), replace);
						if let Some(pic) = step.picture {
							let _ = core.commit(pic.commit).unwrap();
						}
						let _ = core.flush();
						Ok(())
					}
				}
			}};
		}
		match self.codec {
			Codec::H264 => exercise!(api::H264DecodeCore),
			Codec::H265 => exercise!(api::H265DecodeCore),
		}
	}
}

#[cfg(test)]
mod test;

/// A cropped IDR or P picture. The mock driver reads headers, so a single byte stands
/// in for the entropy-coded slice data.
pub(crate) fn decode_unit(codec: Codec, number: u32) -> Vec<u8> {
	let idr = number == 0;
	let mut bytes = if idr {
		parameter_sets(codec, (38, 18), (64, 32)).unwrap()
	} else {
		Vec::new()
	};
	match codec {
		Codec::H264 => {
			use kodecs_h264::{NaluHeader, NaluType, SliceHeaderBuilder, SliceType};
			let (sps, pps) = h264_sets((38, 18), (64, 32)).unwrap();
			let nal = NaluHeader {
				ref_idc: 3,
				type_: if idr { NaluType::SliceIdr } else { NaluType::Slice },
			};
			let mut builder = SliceHeaderBuilder::new(&sps, &pps, if idr { SliceType::I } else { SliceType::P })
				.frame_num(number)
				.pic_order_cnt_lsb(number * 2);
			if idr {
				builder = builder.idr_pic_id(0);
			} else if number == 1 {
				// One real reference plus two unused active list entries.
				builder = builder.num_ref_idx_l0_active(3);
			}
			builder.build(nal).unwrap().write(nal, &sps, &pps, &mut bytes).unwrap();
		}
		Codec::H265 => {
			use kodecs_h265::{SliceHeaderBuilder, SliceType};
			let (kind, slice) = if idr { (19, SliceType::I) } else { (1, SliceType::P) };
			bytes.extend(
				SliceHeaderBuilder::new(kind, slice, TOOLS)
					.count(number)
					.build()
					.unwrap()
					.into_bytes(),
			);
		}
	}
	bytes.push(0xc0);
	bytes
}
