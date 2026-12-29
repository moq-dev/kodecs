// Copyright 2022 The ChromiumOS Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.
//
// Adapted from discord/cros-codecs (encoder/stateless/h264/vaapi.rs), itself
// BSD-3-Clause / Copyright The ChromiumOS Authors. See LICENSE.cros-codecs.

//! Thin VA-API H.264, H.265 and AV1 encoder built on the vendored libva binding.
//!
//! For H.264 it writes the SPS, PPS, and slice headers with kodecs-h264, and
//! drives libva directly for surface upload +
//! slice submission, rather than vendoring cros-codecs's generic multi-backend
//! encoder framework. The per-frame VA buffer population is ported from
//! cros-codecs's `encoder/stateless/h264/vaapi.rs`. H.265 parameter sets and
//! slice headers come from the proven `kodecs-h265` writer and are packed by
//! `h265.rs` alongside the VA buffers.
//!
//! AV1 emits low-overhead OBUs, with a temporal delimiter per picture and a
//! sequence header on each keyframe. H.264 and H.265 use Annex B.
//! AV1 uses one tile at most 4096 pixels wide and 4096 × 2304 pixels in
//! area, counted in whole superblocks. The visible size must meet the
//! driver's alignment because AV1 has no conformance window for cropping.
//! Use [`Limits::check`] to check the size before opening the encoder.
//!
//! Low-latency only: IPPP (no B-frames), one reference frame, matching the
//! VideoToolbox / Media Foundation / NVENC backends in moq-video.
//!
//! Three ways in, cheapest first:
//! - [`Encoder::submit_dmabuf`] with an NV12 DMA-BUF at the encoder's size
//!   encodes the producer's memory in place when the color matches and
//!   no padding is needed (whole 64×64 superblocks for AV1).
//! - [`Encoder::submit_dmabuf`] with any other importable DMA-BUF (packed RGB
//!   from a screen capture, YUYV from a camera, NV12 at another size) converts
//!   and scales it into the encoder's own surface with the video processor, on
//!   the GPU.
//! - [`Encoder::submit_nv12`] uploads CPU pixels.
//!
//! H.264 and H.265 checked on Intel Meteor Lake and Arrow Lake with the iHD driver, and on an
//! AMD RX 9070 with radeonsi, by decoding with ffmpeg's software decoder: CPU
//! and DMA-BUF input come back above 35 dB luma PSNR, and BGRX converts to
//! BT.601 and BT.709 with every channel within 6 code values of the reference.
//! The low-power entrypoint is untested, since those devices expose the full
//! one.

use std::collections::VecDeque;
use std::num::{NonZeroU32, NonZeroUsize};
use std::ops::RangeInclusive;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::Context as _;

use crate::bindings;
use crate::codec::Codec;
use crate::dmabuf::DmaBuf;
use crate::vpp::Processor;
use crate::{
	Color, Config as VaConfig, Context, Display, EncCodedBuffer, Error, ImageMut, MappedCodedBuffer, Picture, Surface,
	SurfaceMemoryDescriptor, SyncError, UsageHint, VAConfigAttrib, VAConfigAttribType, VAEncPackedHeaderType,
	VAEntrypoint, VAGenericValueType, VAImageFormat, VAProfile, VASurfaceAttribType, VA_ATTRIB_NOT_SUPPORTED,
	VA_ENC_PACKED_HEADER_PICTURE, VA_ENC_PACKED_HEADER_SEQUENCE, VA_ENC_PACKED_HEADER_SLICE, VA_FOURCC_NV12,
	VA_FOURCC_P010, VA_INVALID_ID, VA_PICTURE_H264_INVALID, VA_PICTURE_H264_SHORT_TERM_REFERENCE, VA_RC_CBR, VA_RC_VBR,
	VA_RT_FORMAT_RGB32, VA_RT_FORMAT_YUV420,
};
use kodecs_h264::{
	AspectRatio, Colour, Level, NaluHeader, NaluType, PicOrderCnt, Pps, PpsBuilder, Profile, Restriction, SliceHeader,
	SliceHeaderBuilder, SliceType, Sps, SpsBuilder, Timing, VideoSignal, Vui,
};

mod av1;
mod bits;
mod h265;

/// The recommended H.264 and H.265 quantizer floor for [`Config::qp`].
///
/// This is a recommendation, not the finest floor [`Encoder::new`] accepts,
/// which is 0. The floor is the quality: the rate controller holds the stream to
/// [`Config::bitrate`], and a calm scene the floor already codes cleanly spends
/// less instead of buying a finer quantizer than anyone can see. 24 is the
/// coarsest that kept a 720p30 talking head at VMAF 95, the usual mark for
/// transparent, on both iHD (Arrow Lake: 95.8 at 2.9 Mbit/s under a 4 Mbit/s
/// cap, H.265 95.7 at 1.6 under 2.8) and radeonsi (RX 9070: 95.4 at 1.7, H.265
/// 95.4 at 1.5). It also keeps an IDR on easy content from taking a large share
/// of the rate.
pub const DEFAULT_MIN_QP: u8 = 24;
/// The H.264 and H.265 quantizer ceiling and the default end of [`Config::qp`].
///
/// iHD and radeonsi honor the ceiling for ordinary H.264 and H.265 pictures.
/// On Arrow Lake with iHD 26.3.5, a 1080p H.265 noise IDR at 2 Mbit/s and 30
/// fps still chose a coarser quantizer with a requested ceiling of 8. A lower
/// ceiling therefore sets a smallest picture except in that rate-controller
/// corner case. It otherwise steadies IDRs and keeps a still, detailed
/// picture's IDRs sharp, but under congestion missing the rate can cost more
/// than that.
pub const MAX_QP: u8 = 51;
/// The HRD buffer, in frames of the bitrate, sent with every picture. The
/// driver's own default is a second of the rate, which let a second of high
/// motion run half again over the bitrate on radeonsi. It is also what a still
/// scene banks: the first busy frames after one spend all of it, so that second
/// runs this many frames over the bitrate.
pub const HRD_FRAMES: u32 = 3;
/// Window over which libva's rate controller targets the configured bitrate; matches cros-codecs.
pub const RATE_CONTROL_WINDOW_MS: u32 = 1_500;
/// `max_frame_num` upper bound for the low-delay GOP; matches cros-codecs.
const LIMIT: u32 = 2048;

/// Encoder configuration. Dimensions must be even (4:2:0 chroma).
///
/// [`Self::new`] defaults to depth one. Set the public fields after construction when a
/// different configuration is needed.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Config {
	/// Number of pictures in flight, 1 (low latency) through 8.
	pub queue_depth: NonZeroUsize,
	/// The format to encode, Main profile.
	pub codec: Codec,
	/// Visible frame width in pixels.
	pub width: u32,
	/// Visible frame height in pixels.
	pub height: u32,
	/// Frames per second used for timing and rate control, 0 when unknown.
	pub framerate: u32,
	/// The bitrate in bits per second the stream is held to. A calm scene
	/// spends less; see [`RateControl`]. A picture [`qp`](Self::qp)'s ceiling
	/// cannot code within it spends past it, except for the iHD H.265
	/// rate-controller corner case documented by [`MAX_QP`].
	pub bitrate: NonZeroU32,
	/// Keyframe interval in frames.
	pub gop: NonZeroU32,
	/// Inclusive quantizer bounds. `None` selects `24..=51` for H.264/H.265
	/// or `32..=255` for AV1 qindices. The AV1 floor is calibrated to VMAF 95
	/// on radeonsi and cuts calm-scene bitrate. Intel iHD is unverified at 32,
	/// so callers may override it with `Some(...)`. A low ceiling can push busy
	/// scenes past the bitrate.
	/// The range must be nonempty and the ceiling nonzero and at most 51
	/// for H.264/H.265 or 255 for AV1.
	pub qp: Option<RangeInclusive<u8>>,
	/// DRM render node to open (e.g. `/dev/dri/renderD128`).
	///
	/// `None` opens the first node whose driver can encode
	/// [`codec`](Self::codec) at this frame size, and [`Encoder::config`] then
	/// names the node it picked.
	pub device: Option<PathBuf>,
	/// Color space written into the sequence header, and the target of a conversion from RGB.
	///
	/// [`Color::infer`] for the height is what a decoder assumes for an
	/// unlabelled stream.
	pub color: Color,
}

impl Config {
	/// Low-latency 8-bit encoding with inferred color, default QP range and automatic device selection.
	pub fn new(codec: Codec, width: u32, height: u32, framerate: u32, bitrate: NonZeroU32, gop: NonZeroU32) -> Self {
		Self {
			codec,
			width,
			height,
			framerate,
			bitrate,
			gop,
			queue_depth: NonZeroUsize::MIN,
			device: None,
			qp: None,
			color: Color::infer(height),
		}
	}
}

/// One encoded picture.
#[derive(Debug)]
#[non_exhaustive]
pub struct Encoded {
	/// The original shared input after the driver has finished reading it, or `None` for CPU uploads.
	pub input: Option<Arc<DmaBuf>>,
	/// Whether this is an IDR or AV1 key frame, which opens with the sequence
	/// headers and needs no earlier picture to decode.
	pub keyframe: bool,
}

/// The rate control mode that holds a stream to [`Config::bitrate`], picked at
/// open for the driver.
///
/// Either way the bitrate is the ceiling the driver's rate controller aims to
/// hold the stream under, through the [`HRD_FRAMES`] buffer, and the quantizer
/// floor is its quality, so a calm scene falls below the bitrate. It is a
/// target, not a guarantee. When a still picture turned to noise at 640×360
/// and 30 fps, iHD H.264 peaked at 2.45 Mbit/s over one second with a
/// 2 Mbit/s limit. Neither driver's
/// `VA_RC_QVBR` gets there: on iHD it held a high-motion clip to 59% of the
/// bitrate whatever the quality factor, and on radeonsi it scored 93.3 VMAF at
/// the full bitrate where CBR and the floor scored 95.4 at 43% of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RateControl {
	/// `VA_RC_VBR` for iHD, whose CBR ignores the floor on still pictures.
	/// The configured bitrate is the peak. H.265 and AV1 target the full rate and
	/// H.264 targets 90% to leave room for a burst when motion resumes.
	Variable,
	/// `VA_RC_CBR` without filler, for every other driver. radeonsi honors the
	/// floor and the HRD here, where its VBR let a high-motion second run half
	/// again over the bitrate.
	Constant,
}

impl RateControl {
	/// The mode for the driver named `vendor` (`vaQueryVendorString`), whose
	/// `VAConfigAttribRateControl` reads `offered`.
	fn pick(vendor: &str, offered: u32) -> Self {
		match vendor.starts_with("Intel iHD driver") && offered & VA_RC_VBR != 0 {
			true => Self::Variable,
			false => Self::Constant,
		}
	}

	fn va(self) -> u32 {
		match self {
			Self::Variable => VA_RC_VBR,
			Self::Constant => VA_RC_CBR,
		}
	}
}

/// Per-frame reference metadata.
#[derive(Copy, Clone)]
struct FrameMeta {
	poc: u32,
	frame_num: u32,
}

impl FrameMeta {
	/// Returns the H.264 order count and frame number of the picture `count` pictures after an IDR.
	///
	/// frame_num counts modulo MaxFrameNum, and the slice header carries only
	/// the low bits of the picture order count; the full count goes to the
	/// driver in the picture parameters.
	fn new(count: u32) -> Self {
		Self {
			poc: count.wrapping_mul(2),
			frame_num: count % LIMIT,
		}
	}
}

/// The picture a P picture predicts from: the previous one.
#[derive(Copy, Clone)]
struct Reference {
	/// Its reconstructed surface.
	surface: crate::bindings::VASurfaceID,
	/// How many pictures after the IDR it came.
	count: u32,
}

/// What one picture's parameter buffers are built from.
struct PictureInfo<'a> {
	idr: bool,
	/// How many IDR pictures came before this one.
	idr_id: u32,
	/// How many pictures after the IDR this one comes.
	count: u32,
	/// The surface its reconstruction is written to.
	recon: crate::bindings::VASurfaceID,
	reference: Option<Reference>,
	coded: &'a EncCodedBuffer,
	bitrate: u32,
}

/// The bitstream syntax of the stream being encoded.
#[expect(clippy::large_enum_variant, reason = "one per encoder, built once and never moved")]
enum Syntax {
	Av1(av1::Stream),
	H264 {
		sps: Sps,
		pps: Pps,
		/// The packed header kinds the driver takes from us; it writes the rest.
		packed: u32,
	},
	H265 {
		stream: h265::Stream,
		/// The packed header kinds the driver takes from us; it writes the rest.
		packed: u32,
	},
}

/// The effective quantizer bounds. A ceiling of zero would turn off libva's limit.
fn quantizers(codec: Codec, requested: Option<&RangeInclusive<u8>>) -> anyhow::Result<(u8, u8)> {
	let (floor, max) = match codec {
		Codec::H264 | Codec::H265 => (DEFAULT_MIN_QP, MAX_QP),
		Codec::Av1 => (32, u8::MAX),
	};
	let Some(range) = requested else {
		return Ok((floor, max));
	};
	anyhow::ensure!(
		!range.is_empty() && (1..=max).contains(range.end()),
		"a QP range of {range:?}, which needs a floor at or below a ceiling of 1 to {max}"
	);
	Ok((*range.start(), *range.end()))
}

/// Only the first `pending` slots of the ring have work outstanding.
struct Slot {
	staging: Option<crate::image::Created>,
	input: Surface<()>,
	coded: EncCodedBuffer,
	job: Option<Job>,
}

enum Source {
	Cpu,
	Converted(Arc<DmaBuf>),
	Direct(Surface<Arc<DmaBuf>>),
}

struct Job {
	source: Source,
	keyframe: bool,
	previous: Option<(usize, u32)>,
	reset: bool,
	synced: bool,
}

enum SubmitPictureError {
	Before(anyhow::Error),
	Mid(anyhow::Error),
}

impl SubmitPictureError {
	fn into_error(self) -> anyhow::Error {
		match self {
			Self::Before(error) | Self::Mid(error) => error,
		}
	}

	fn is_mid(&self) -> bool {
		matches!(self, Self::Mid(_))
	}
}

impl Slot {
	fn retire(&mut self) {
		self.input.retire();
		std::mem::forget(self.staging.take());
		if let Some(job) = &self.job {
			if let Source::Direct(surface) = &job.source {
				surface.retire();
			}
		}
	}

	fn sync(&mut self) -> Result<(), SyncError> {
		let job = self.job.as_mut().expect("submitted slot");
		if !job.synced {
			match &job.source {
				Source::Direct(surface) => surface.sync_checked()?,
				_ => self.input.sync_checked()?,
			}
			job.synced = true;
		}
		Ok(())
	}

	fn ready(&self) -> Result<bool, crate::VaError> {
		let job = self.job.as_ref().expect("submitted slot");
		if job.synced {
			return Ok(true);
		}
		match &job.source {
			Source::Direct(surface) => surface.ready(),
			_ => self.input.ready(),
		}
	}
}

/// A low-latency VA-API encoder producing Annex B (H.264/H.265) or AV1 OBUs.
pub struct Encoder {
	config: Config,
	qp: (u8, u8),
	syntax: Syntax,

	slots: VecDeque<Slot>,
	pending: usize,
	/// The driver's NV12 image format, which [`Encoder::submit_nv12`] uploads through; `None` when it has none.
	nv12: Option<VAImageFormat>,
	recon: Vec<Surface<()>>,
	/// Reference from the previous encoded frame: (recon index, pictures after the IDR).
	reference: Option<(usize, u32)>,

	counter: u32,
	/// IDR pictures coded so far, so two in a row carry different H.264 `idr_pic_id`s.
	idrs: u32,

	/// The video processor converting and scaling DMA-BUF input, opened on the
	/// first frame that needs it.
	processor: Option<Processor>,
	/// Set by a bitrate change, and cleared by the next frame, which asks the
	/// driver to restart its rate controller at the new target.
	reset_rate_control: bool,
	rate_control: RateControl,
	/// Whether this session is permanently closed: by a failed sync that left DMA ownership
	/// ambiguous, which [`Self::poison`] leaks, or by a failed context rebuild, which leaks nothing.
	dead: bool,
	context_size: (u32, u32),

	// Drop order: encode resources before the display they belong to.
	context: Rc<Context>,
	_va_config: Option<VaConfig>,
	display: Display,
}

impl Encoder {
	/// Opens [`Config::device`], or the first render node that encodes [`Config::codec`] at the frame size, and sets up an encode session for `config`.
	///
	/// # Errors
	///
	/// Fails when the frame size is zero or odd or outside the driver's [`Limits`], when [`Config::framerate`]
	/// exceeds 65535, when [`Config::qp`] is empty,
	/// exceeds its codec’s bounds or ends at 0, when libva cannot be loaded, when the named node cannot be opened
	/// or does not encode the codec (a named node is never swapped for
	/// another), when no node encodes it, and when the driver refuses the
	/// session. H.265 and AV1 require compatible coding tools and packed
	/// headers. The picture size and rate must fit a supported level. For
	/// AV1 the target bitrate must fit too, and the single tile is limited to
	/// 588,251,136 luma samples per second (AV1 Annex A.3).
	pub fn new(mut config: Config) -> anyhow::Result<Self> {
		crate::check_depth(config.queue_depth)?;
		let (width, height) = (config.width, config.height);
		if width == 0 || height == 0 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
			anyhow::bail!("a {width}x{height} frame, which 4:2:0 chroma needs nonzero and even");
		}
		// The driver's rate control takes 16 bits of it, and the VUI's field rate doubles it.
		if config.framerate > u32::from(u16::MAX) {
			anyhow::bail!(
				"a framerate of {}, above the {} VA-API carries",
				config.framerate,
				u16::MAX
			);
		}
		let qp = quantizers(config.codec, config.qp.as_ref())?;
		let codec = config.codec;
		let (device, display) = match config.device.take() {
			Some(device) => {
				let display = Display::open_drm_display(&device)
					.map_err(|e| anyhow::anyhow!("open DRM display {device:?}: {e:?}"))?;
				(device, display)
			}
			None => crate::display::open_first(|display| probe(display, codec)?.check(width, height))
				.map_err(|e| e.context(format!("find a render node that encodes {codec:?} at {width}x{height}")))?,
		};

		config.device = Some(device);
		Self::from_display(config, qp, display)
	}

	/// Sets up a session on `display`, for a `config` that [`new`](Self::new) checked and whose quantizer bounds are `qp`.
	fn from_display(config: Config, qp: (u8, u8), display: Display) -> anyhow::Result<Self> {
		let codec = config.codec;
		let entrypoint = encode_entrypoint(&display, codec)?;
		let rate_control = RateControl::pick(
			&display.query_vendor_string().unwrap_or_default(),
			config_attribute(
				&display,
				codec,
				entrypoint,
				VAConfigAttribType::VAConfigAttribRateControl,
			),
		);
		let mut attrs = vec![
			VAConfigAttrib {
				type_: VAConfigAttribType::VAConfigAttribRTFormat,
				value: VA_RT_FORMAT_YUV420,
			},
			VAConfigAttrib {
				type_: VAConfigAttribType::VAConfigAttribRateControl,
				value: rate_control.va(),
			},
		];
		// The parameter sets go out as packed headers, so the VUI (color, frame
		// buffering) and the level are ours. For H.264 that is the SPS and PPS;
		// iHD takes them without being told, and a driver that follows the spec
		// writes its own unless the config asks. For H.265 it is the VPS, SPS and
		// PPS as one sequence header. Each slice header is packed too, as ffmpeg
		// packs them; the driver writes the slice headers if it does not take
		// them. radeonsi needs them for H.264: it takes the slice's NAL header
		// from the packed one, and drops the packed parameter sets without one.
		let wanted = match codec {
			Codec::Av1 => av1::PACKED,
			Codec::H264 => VA_ENC_PACKED_HEADER_SEQUENCE | VA_ENC_PACKED_HEADER_PICTURE | VA_ENC_PACKED_HEADER_SLICE,
			Codec::H265 => VA_ENC_PACKED_HEADER_SEQUENCE | VA_ENC_PACKED_HEADER_SLICE,
		};
		let packed = config_attribute(
			&display,
			codec,
			entrypoint,
			VAConfigAttribType::VAConfigAttribEncPackedHeaders,
		) & wanted;
		// VA's H.265 sequence parameters have no conformance window and carry no
		// VUI here, so an SPS the driver writes would lose the crop and the color.
		if codec == Codec::H265 && packed & VA_ENC_PACKED_HEADER_SEQUENCE == 0 {
			anyhow::bail!("the driver takes no packed H.265 sequence header, which the crop and color need");
		}
		if packed != 0 {
			attrs.push(VAConfigAttrib {
				type_: VAConfigAttribType::VAConfigAttribEncPackedHeaders,
				value: packed,
			});
		} else {
			tracing::warn!("the driver takes no packed {codec:?} headers; the stream carries the driver's own");
		}
		let va_config = display
			.create_config(attrs, profile(codec), entrypoint)
			.map_err(|e| anyhow::anyhow!("create VA config: {e:?}"))?;
		let surface_attributes = va_config
			.query_surface_attributes()
			.map_err(|e| anyhow::anyhow!("query {codec:?} encode surface attributes: {e:?}"))?;
		limits(&display, codec, entrypoint, &surface_attributes)?.check(config.width, config.height)?;

		let syntax = match codec {
			Codec::Av1 => Syntax::Av1(av1::Stream::new(&display, entrypoint, &surface_attributes, &config)?),
			Codec::H264 => {
				let (sps, pps) = build_sps_pps(&config)?;
				Syntax::H264 { sps, pps, packed }
			}
			Codec::H265 => Syntax::H265 {
				stream: h265::Stream::new(&display, entrypoint, &surface_attributes, &config)?,
				packed,
			},
		};
		// H.264 sizes the context and its references to the frame, which has
		// always worked; H.265 to whole minimum coding blocks, as ffmpeg does,
		// and to the driver's surface alignment.
		let size = match &syntax {
			Syntax::H264 { .. } => (config.width, config.height),
			Syntax::H265 { stream, .. } => stream.coded(),
			Syntax::Av1(stream) => stream.coded,
		};

		let context = display
			.create_context::<()>(&va_config, size.0, size.1, None, true)
			.map_err(|e| anyhow::anyhow!("create VA context: {e:?}"))?;

		let (slots, recon) = ring(&display, &context, &config, size)?;
		let nv12 = display
			.query_image_formats()
			.map_err(|e| anyhow::anyhow!("query image formats: {e:?}"))?
			.into_iter()
			.find(|format| format.fourcc == VA_FOURCC_NV12);

		tracing::info!(
			"opened VA-API {codec:?} encoder on {:?}: {}x{} @ {}fps, {} bps, {:?} rate control, low power: {}",
			config.device,
			config.width,
			config.height,
			config.framerate,
			config.bitrate,
			rate_control,
			entrypoint == VAEntrypoint::VAEntrypointEncSliceLP,
		);
		Ok(Self {
			config,
			qp,
			syntax,
			slots,
			pending: 0,
			nv12,
			recon,
			reference: None,
			counter: 0,
			idrs: 0,
			processor: None,
			reset_rate_control: false,
			rate_control,
			dead: false,
			context_size: size,
			context,
			_va_config: Some(va_config),
			display,
		})
	}

	/// Uploads tightly packed NV12 and submits a picture without waiting for completion.
	/// `keyframe` requests a new GOP, including after a refused input. A full queue does not
	/// remember the request.
	///
	/// # Errors
	/// [`Error::QueueFull`] means nothing was submitted. Receive a picture, then retry. It does not
	/// remember `keyframe: true`.
	/// Fails when the input is too short or the driver refuses the upload or submission.
	/// A render or end failure discards this picture and every pending picture,
	/// releases their input shares, rebuilds the context, and makes the next
	/// submission an IDR. A poisoned session must be dropped and recreated.
	/// Drain a full ring with [`Self::receive`] before submitting again.
	pub fn submit_nv12(&mut self, nv12: &[u8], keyframe: bool) -> Result<(), Error> {
		self.request(keyframe)?;
		let format = self
			.nv12
			.context("driver has no NV12 image format")
			.map_err(Error::Failed)?;
		let slot = &mut self.slots[self.pending];
		upload_nv12(format, &mut slot.input, &mut slot.staging, nv12).map_err(Error::Failed)?;
		// The driver orders the encode after the upload. Without an encode to wait on,
		// finish the upload here before reusing its image.
		if let Err(error) = self.submit_source(Source::Cpu) {
			match error {
				SubmitPictureError::Before(error) => {
					// A failed vaBeginPicture leaves the upload as the only
					// asynchronous operation. Finish it before reusing this slot.
					if let Err(sync) = self.slots[self.pending].input.sync_checked() {
						if sync.ambiguous {
							self.poison();
						}
						return Err(Error::Failed(anyhow::anyhow!(sync.error)));
					}
					return Err(Error::Failed(error));
				}
				SubmitPictureError::Mid(error) => return Err(Error::Failed(error)),
			}
		}
		Ok(())
	}

	/// Encodes one frame held in a DMA-BUF, as [`submit_nv12`](Self::submit_nv12)
	/// does one in memory.
	///
	/// An NV12 buffer at the encoder's size, which the encoder reads without
	/// padding (whole H.264 macroblocks, H.265 minimum coding blocks or
	/// AV1 64×64 superblocks, with the driver's required alignment), and whose
	/// [`color`](DmaBuf::color) is the stream's or unknown, is imported and
	/// encoded in place. Any other mapped format or size goes through the video processor into the encoder's own surface
	/// first: scaled to the encoder's size and converted to [`Config::color`].
	/// An 8-bit YUV buffer with no color of its own is taken to be in that space
	/// already. P010 requires an explicit SDR color. Nothing reaches the CPU on either path.
	///
	/// The macroblock condition is not a formality: the encoder reads whole
	/// macroblocks, so it reads 1088 rows of a 1080-row picture, and a producer
	/// that places the chroma plane right after the last visible luma row
	/// (PipeWire does) has nothing there to read.
	///
	/// The producer must finish writing before submission and keep the pixels unchanged
	/// until all readers have returned their shares. This does not wait on producer fences.
	/// [`Self::receive`] returns the same allocation in [`Encoded::input`]. Check
	/// [`Self::is_full`] before handing over the last share. A rejected submission
	/// drops its share immediately. Conversion, when required, completes before submission.
	///
	/// # Errors
	///
	/// [`Error::QueueFull`] means nothing was submitted. Receive a picture, then retry. It does not
	/// remember `keyframe: true`, and the rejected input share is dropped.
	///
	/// [`Error::Refused`] for untagged P010, when the driver refuses to import the buffer (an
	/// unsupported modifier or layout), and when the buffer needs the video
	/// processor and the device has none or it refuses the conversion. No picture
	/// was coded, so a caller can fall back to
	/// [`submit_nv12`](Self::submit_nv12) for the same frame.
	///
	/// [`Error::Failed`] when the device's video processor does not open, the
	/// conversion does not finish, or the encode itself fails. A render or end
	/// failure discards this picture and every pending picture, releases their
	/// input shares, rebuilds the context, and makes the next submission an IDR.
	/// A poisoned session must be dropped and recreated.
	pub fn submit_dmabuf(&mut self, buffer: Arc<DmaBuf>, keyframe: bool) -> Result<(), Error> {
		self.request(keyframe)?;
		// The import refuses a format with no VA-API name.
		let fourcc = buffer.fourcc();
		if fourcc == Some(VA_FOURCC_P010) && buffer.color.is_none() {
			return Err(Error::Refused(anyhow::anyhow!(
				"untagged P010 input has no declared SDR color"
			)));
		}
		let color = self.config.color;
		let size = (self.config.width, self.config.height);
		let unpadded = match &self.syntax {
			Syntax::H264 { .. } => size.0.is_multiple_of(16) && size.1.is_multiple_of(16),
			Syntax::H265 { stream, .. } => stream.coded() == size,
			Syntax::Av1(stream) => stream.coded == size,
		};
		let in_place = fourcc == Some(VA_FOURCC_NV12)
			&& (buffer.width, buffer.height) == size
			&& unpadded
			&& buffer.color.is_none_or(|own| own == color);
		if in_place {
			let source = DmaBuf::import_owned(buffer, &self.display, Some(UsageHint::USAGE_HINT_ENCODER))
				.map_err(Error::Refused)?;
			return self
				.submit_source(Source::Direct(source))
				.map_err(|error| Error::Failed(error.into_error()));
		}

		let input_color = match fourcc.and_then(crate::dmabuf::rt_format) == Some(VA_RT_FORMAT_RGB32) {
			true => None,
			false => Some(buffer.color.unwrap_or(color)),
		};
		let source = DmaBuf::import_owned(Arc::clone(&buffer), &self.display, Some(UsageHint::USAGE_HINT_VPP_READ))
			.map_err(Error::Refused)?;
		if self.processor.is_none() {
			self.processor = Some(Processor::with_display(self.display.clone())?);
		}
		let processor = self.processor.as_ref().expect("opened above");
		if let Err(error) = processor.convert(&source, &self.slots[self.pending].input, input_color, Some(color)) {
			if processor.is_dead() {
				// The processor could not establish that either surface is idle.
				// Retain the imported DMA-BUF and close this encoder too.
				self.poison();
				std::mem::forget(source);
				std::mem::forget(buffer);
				return Err(error);
			}
			return Err(error);
		}
		self.submit_source(Source::Converted(buffer))
			.map_err(|error| Error::Failed(error.into_error()))
	}

	/// Changes [`Config::bitrate`], in bits per second, from the next frame on.
	///
	/// The rate control parameters go out with every frame, so this neither
	/// forces an IDR nor rebuilds the session; the next frame also asks the
	/// driver to reset its rate controller. It then converges over its window,
	/// [`RATE_CONTROL_WINDOW_MS`].
	///
	/// For every codec the signaled level stays fixed. Raising the bitrate
	/// in place can exceed that level's limit. If strict level conformance
	/// is required, stay within the original limit or reopen the encoder.
	pub fn set_bitrate(&mut self, bitrate: NonZeroU32) {
		if bitrate != self.config.bitrate {
			self.reset_rate_control = true;
		}
		self.config.bitrate = bitrate;
	}

	/// Returns how the bitrate is spent, picked at open from what the driver offers.
	pub fn rate_control(&self) -> RateControl {
		self.rate_control
	}

	/// Returns the configuration in effect, including a bitrate changed since opening and the render node picked when none was named.
	pub fn config(&self) -> &Config {
		&self.config
	}

	/// Whether all input slots are occupied.
	pub fn is_full(&self) -> bool {
		self.pending == self.config.queue_depth.get()
	}

	fn request(&mut self, keyframe: bool) -> Result<(), Error> {
		if self.dead {
			return Err(Error::Failed(anyhow::anyhow!("encoder session is poisoned")));
		}
		if self.is_full() {
			return Err(Error::QueueFull);
		}
		if keyframe {
			self.counter = 0;
		}
		Ok(())
	}

	fn submit_source(&mut self, source: Source) -> Result<(), SubmitPictureError> {
		let is_idr = self.counter.is_multiple_of(self.config.gop.get());
		if is_idr {
			self.counter = 0;
		}
		// Reconstruction rotates independently of the GOP, even on consecutive forced IDRs.
		let recon_idx = self.reference.map_or(0, |(index, _)| (index + 1) % self.recon.len());
		let reference = self.reference.filter(|_| !is_idr).map(|(index, count)| Reference {
			surface: self.recon[index].id(),
			count,
		});
		let slot = &self.slots[self.pending];
		debug_assert!(slot.job.is_none());
		debug_assert!(is_idr || reference.is_some());
		let info = PictureInfo {
			idr: is_idr,
			idr_id: self.idrs,
			count: self.counter,
			recon: self.recon[recon_idx].id(),
			reference,
			coded: &slot.coded,
			bitrate: self.config.bitrate.get(),
		};
		let submit = match &source {
			Source::Direct(surface) => self.encode_surface(surface, &info),
			_ => self.encode_surface(&slot.input, &info),
		};
		if let Err(error) = submit {
			if error.is_mid() {
				let sync_error = match match &source {
					Source::Direct(surface) => surface.sync_checked(),
					Source::Cpu | Source::Converted(_) => self.slots[self.pending].input.sync_checked(),
				} {
					Ok(()) => None,
					Err(sync) if sync.ambiguous => {
						self.poison();
						Self::retain_source(source);
						return Err(SubmitPictureError::Mid(
							anyhow::anyhow!(sync.error).context("sync failed encode picture before context rebuild"),
						));
					}
					Err(sync) => Some(sync.error),
				};
				if let Err(error) = self.discard_pending() {
					// The wedged context leaked with this picture still begun on its input.
					Self::retain_source(source);
					return Err(SubmitPictureError::Mid(error));
				}
				self.rebuild_context().map_err(SubmitPictureError::Mid)?;
				if let Some(sync_error) = sync_error {
					return Err(SubmitPictureError::Mid(
						anyhow::anyhow!(sync_error).context("sync failed encode picture before context rebuild"),
					));
				}
			}
			return Err(error);
		}
		self.slots[self.pending].job = Some(Job {
			source,
			keyframe: is_idr,
			previous: self.reference,
			reset: self.reset_rate_control,
			synced: false,
		});
		self.pending += 1;
		self.reference = Some((recon_idx, self.counter));
		self.counter += 1;
		self.idrs = self.idrs.wrapping_add(u32::from(is_idr));
		self.reset_rate_control = false;
		Ok(())
	}

	fn encode_surface<D: SurfaceMemoryDescriptor>(
		&self,
		source: &Surface<D>,
		info: &PictureInfo<'_>,
	) -> Result<(), SubmitPictureError> {
		let mut picture = Picture::new(Rc::clone(&self.context), source);

		self.add_buffers(&mut picture, info)
			.context("prepare VA encode buffers")
			.map_err(SubmitPictureError::Before)?;

		let picture = picture
			.begin()
			.map_err(|e| SubmitPictureError::Before(anyhow::anyhow!(e).context("begin encode")))?;
		let picture = picture
			.render()
			.map_err(|e| SubmitPictureError::Mid(anyhow::anyhow!(e).context("render encode")))?;
		picture
			.end()
			.map_err(|e| SubmitPictureError::Mid(anyhow::anyhow!(e).context("end encode")))?;
		Ok(())
	}

	fn add_buffers<T>(
		&self,
		picture: &mut Picture<crate::PictureNew, T>,
		info: &PictureInfo<'_>,
	) -> anyhow::Result<()> {
		// VA-API spec buffer order: sequence, picture, slice, then packed headers,
		// then rate-control misc params.
		match &self.syntax {
			Syntax::H264 { sps, pps, packed } => h264_buffers(picture, sps, pps, info, *packed)?,
			Syntax::H265 { stream, packed } => stream.buffers(picture, &self.config, info, *packed)?,
			Syntax::Av1(stream) => stream.buffers(picture, &self.config, info, self.qp)?,
		}

		let bits_per_second = self.config.bitrate.get();
		// libva reads a zero bound as unset. `new` refuses a ceiling of 0, and a
		// floor of 0 is no floor either way.
		let (min_qp, max_qp) = self.qp;
		// iHD's MaxFrameSize shrinks IDRs but leaves the H.264 burst unchanged.
		let target_percentage = match (self.rate_control, self.config.codec) {
			(RateControl::Variable, Codec::H264) => 90,
			_ => 100,
		};
		// A live picture cannot be skipped to meet the bitrate. Avoid padding cheap frames with filler.
		let mut rc_flags = bindings::_VAEncMiscParameterRateControl__bindgen_ty_1__bindgen_ty_1::default();
		// These fields are integer bitfields. The zero-initialized reserved bits stay zero.
		rc_flags.set_reset(u32::from(self.reset_rate_control));
		rc_flags.set_disable_frame_skip(1);
		rc_flags.set_disable_bit_stuffing(1);
		rc_flags.set_mb_rate_control(0);
		rc_flags.set_temporal_id(0);
		rc_flags.set_cfs_I_frames(0);
		rc_flags.set_enable_parallel_brc(0);
		rc_flags.set_enable_dynamic_scaling(0);
		rc_flags.set_frame_tolerance_mode(0);
		let rc = crate::MiscEncParamBuffer::new(bindings::VAEncMiscParameterRateControl {
			bits_per_second,
			target_percentage,
			window_size: RATE_CONTROL_WINDOW_MS,
			initial_qp: u32::from(min_qp.midpoint(max_qp).max(1)),
			min_qp: u32::from(min_qp),
			basic_unit_size: 0,
			rc_flags: bindings::_VAEncMiscParameterRateControl__bindgen_ty_1 { bits: rc_flags },
			ICQ_quality_factor: 0,
			max_qp: u32::from(max_qp),
			quality_factor: 0,
			target_frame_size: 0,
			va_reserved: Default::default(),
		});
		picture.add_param(&rc)?;
		// Send HRD after rate control, which radeonsi reads as resetting the buffer.
		let hrd_size = hrd_size(bits_per_second, self.config.framerate);
		let hrd = crate::MiscEncParamBuffer::new(bindings::VAEncMiscParameterHRD {
			initial_buffer_fullness: hrd_size,
			buffer_size: hrd_size,
			va_reserved: Default::default(),
		});
		picture.add_param(&hrd)?;
		let framerate = crate::MiscEncParamBuffer::new(bindings::VAEncMiscParameterFrameRate {
			// The high 16 bits hold the denominator, one for integer frame rates.
			framerate: (1 << 16) | (self.config.framerate & 0xffff),
			framerate_flags: bindings::_VAEncMiscParameterFrameRate__bindgen_ty_1 { value: 0 },
			va_reserved: Default::default(),
		});
		picture.add_param(&framerate)?;
		Ok(())
	}

	/// Waits for every pending picture and discards it, releasing its input share.
	///
	/// An ambiguous sync poisons the session.
	fn discard_pending(&mut self) -> anyhow::Result<()> {
		for slot in self.slots.iter_mut().take(self.pending) {
			if let Err(error) = slot.sync() {
				if error.ambiguous {
					self.poison();
					return Err(anyhow::anyhow!(error.error).context("sync encoder before context rebuild"));
				}
			}
			if let Some(job) = slot.job.take() {
				self.idrs = self.idrs.wrapping_sub(u32::from(job.keyframe));
				self.reset_rate_control |= job.reset;
			}
		}
		self.pending = 0;
		Ok(())
	}

	/// Replaces a context left mid-picture by a render or end failure, once the caller has synced
	/// that picture's input and [discarded](Self::discard_pending) the ones before it.
	///
	/// A failure closes the session, but everything is idle by then, so it leaks nothing.
	fn rebuild_context(&mut self) -> anyhow::Result<()> {
		// Dead until the replacements exist, since the ring is empty in between.
		self.dead = true;
		// The wedged context goes after its buffers and before the surfaces its discarded
		// picture names.
		let inputs: Vec<_> = self.slots.drain(..).map(|slot| slot.input).collect();
		self.context.destroy();
		drop(inputs);
		self.recon.clear();

		let config = self._va_config.as_ref().expect("the encoder owns its VA config");
		let context = self
			.display
			.create_context::<()>(config, self.context_size.0, self.context_size.1, None, true)
			.map_err(|e| anyhow::anyhow!("rebuild VA encode context: {e:?}"))?;
		(self.slots, self.recon) =
			ring(&self.display, &context, &self.config, self.context_size).context("rebuild VA encode context")?;
		self.context = context;
		self.reference = None;
		self.counter = 0;
		self.reset_rate_control = true;
		self.dead = false;
		Ok(())
	}

	/// Waits for the oldest picture, appends its access unit to `out`, and returns its metadata.
	/// Returns `None` for an empty queue. Clear `out` first to reuse it for just this picture.
	///
	/// # Errors
	/// A sync, map, or overflow failure leaves `out` unchanged. At depth one, a failed
	/// P picture keeps the previous reference and a failed IDR forces another IDR.
	/// At higher depths all outstanding pictures are synchronized and discarded,
	/// dropping their input shares. The next submission starts a new GOP.
	pub fn receive(&mut self, out: &mut Vec<u8>) -> anyhow::Result<Option<Encoded>> {
		anyhow::ensure!(!self.dead, "encoder session is poisoned");
		if self.pending == 0 {
			return Ok(None);
		}
		if let Err(error) = self.slots[0].sync() {
			if error.ambiguous {
				self.poison();
			} else {
				self.recover(0);
			}
			return Err(anyhow::anyhow!(error.error).context("sync encoder input"));
		}
		let slot = &mut self.slots[0];
		let result = (|| {
			let mapped = MappedCodedBuffer::new(&mut slot.coded).context("map coded buffer")?;
			concat_coded(mapped.iter().map(|segment| (segment.status, segment.buf)), out)
		})();
		if let Err(error) = result {
			self.recover(0);
			return Err(error);
		}
		let job = self.pop();
		let input = match job.source {
			Source::Cpu => None,
			Source::Converted(buffer) => Some(buffer),
			Source::Direct(surface) => Some(Arc::clone(surface.as_ref())),
		};
		Ok(Some(Encoded {
			keyframe: job.keyframe,
			input,
		}))
	}

	/// Like [`Self::receive`], returning `None` also when the oldest surface is still busy.
	pub fn try_receive(&mut self, out: &mut Vec<u8>) -> anyhow::Result<Option<Encoded>> {
		anyhow::ensure!(!self.dead, "encoder session is poisoned");
		if self.pending == 0 {
			return Ok(None);
		}
		match self.slots[0].ready() {
			Ok(false) => Ok(None),
			Ok(true) => self.receive(out),
			Err(error) => {
				// A failed status query is only a failed poll. Keep the picture
				// queued so the caller can use receive to wait for it.
				Err(error.into())
			}
		}
	}

	/// Waits for all submitted work. Pictures and inputs remain queued for [`Self::receive`].
	/// On a sync failure, pictures completed before the failure remain available.
	/// Recovery discards the failed job and its successors as in [`Self::receive`].
	pub fn flush(&mut self) -> anyhow::Result<()> {
		anyhow::ensure!(!self.dead, "encoder session is poisoned");
		for (i, slot) in self.slots.iter_mut().take(self.pending).enumerate() {
			if let Err(error) = slot.sync() {
				if error.ambiguous {
					self.poison();
				} else {
					self.recover(i);
				}
				return Err(anyhow::anyhow!(error.error));
			}
		}
		Ok(())
	}

	fn pop(&mut self) -> Job {
		let job = self.slots[0].job.take().expect("submitted slot");
		self.slots.rotate_left(1);
		self.pending -= 1;
		job
	}

	fn recover(&mut self, failed: usize) {
		let job = self.slots[failed].job.as_ref().expect("failed slot");
		if self.slots.len() == 1 && !job.keyframe {
			self.reference = job.previous;
			self.counter -= 1;
		} else {
			self.reference = None;
			self.counter = 0;
		}
		let failed_job = self.slots[failed].job.take().expect("failed slot");
		self.idrs = self.idrs.wrapping_sub(u32::from(failed_job.keyframe));
		self.reset_rate_control |= failed_job.reset;
		for slot in self.slots.range_mut(failed + 1..self.pending) {
			if slot.job.as_ref().is_some_and(|job| !job.synced) {
				if let Err(error) = slot.sync() {
					if error.ambiguous {
						self.poison();
						return;
					}
				}
			}
			let job = slot.job.take().expect("submitted slot");
			self.idrs = self.idrs.wrapping_sub(u32::from(job.keyframe));
			self.reset_rate_control |= job.reset;
		}
		self.pending = failed;
	}

	/// Permanently closes the session while retaining every VA handle that could
	/// still be touched by a driver after an ambiguous sync failure.
	fn poison(&mut self) {
		if self.dead {
			return;
		}
		self.dead = true;
		for slot in &mut self.slots {
			slot.retire();
		}
		for surface in &self.recon {
			surface.retire();
		}
		let slots = std::mem::take(&mut self.slots);
		let recon = std::mem::take(&mut self.recon);
		std::mem::forget(slots);
		std::mem::forget(recon);
		if let Some(processor) = self.processor.take() {
			std::mem::forget(processor);
		}
		if let Some(config) = self._va_config.take() {
			std::mem::forget(config);
		}
		std::mem::forget(Rc::clone(&self.context));
		std::mem::forget(self.display.clone());
	}

	fn retain_source(source: Source) {
		match source {
			Source::Direct(surface) => {
				surface.retire();
				std::mem::forget(surface);
			}
			Source::Converted(buffer) => std::mem::forget(buffer),
			Source::Cpu => {}
		}
	}
}

impl Drop for Encoder {
	fn drop(&mut self) {
		if self.dead {
			return;
		}
		for slot in self.slots.iter_mut().take(self.pending) {
			if slot.sync().is_err_and(|error| error.ambiguous) {
				self.poison();
				return;
			}
		}
	}
}

/// Joins the coded segments, refusing a picture a driver reports it cut off at
/// the end of the coded buffer: a decoder would show garbage and predict from
/// it. radeonsi reports no such cut, which [`coded_size`] leaves no room for.
fn concat_coded<'a>(
	segments: impl IntoIterator<Item = (u32, &'a [u8])> + Clone,
	out: &mut Vec<u8>,
) -> anyhow::Result<()> {
	let mut total = 0usize;
	for (status, buf) in segments.clone() {
		if status & crate::bindings::VA_CODED_BUF_STATUS_SLICE_OVERFLOW_MASK != 0 {
			anyhow::bail!("the coded picture overflowed its buffer");
		}
		total = total.checked_add(buf.len()).context("coded size overflow")?;
	}
	out.try_reserve(total)?;
	for (_, buf) in segments {
		out.extend_from_slice(buf);
	}
	Ok(())
}

/// The frame sizes a driver encodes a codec at, as [`probe`] reports them.
///
/// A missing bound is unknown. Use [`Limits::check`] to account for surface
/// alignment and rounding to whole H.265 minimum coding blocks or AV1
/// 64×64 superblocks. AV1 also requires visible dimensions aligned as the
/// driver specifies. One AV1 tile has a maximum width of 4096 pixels and
/// a maximum area of 4096 × 2304 pixels, including superblock padding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
	/// Smallest coded width in pixels.
	pub min_width: Option<u32>,
	/// Smallest coded height in pixels.
	pub min_height: Option<u32>,
	/// Largest coded width in pixels.
	pub max_width: Option<u32>,
	/// Largest coded height in pixels.
	pub max_height: Option<u32>,
	/// The multiple, across and down, a frame is rounded up to when it is coded.
	round: (u32, u32),
	/// Largest coded area in pixels for a single tile, if limited.
	max_area: Option<u64>,
	// AV1 has no conformance window to crop a driver-rounded output.
	visible_alignment: (u32, u32),
}

impl Limits {
	/// The driver's required visible width and height multiples in pixels.
	///
	/// AV1 cannot crop padded output. For codecs with cropping, or when
	/// the driver names no alignment, this returns `(1, 1)`. The 4:2:0
	/// encoder still requires both dimensions to be even.
	pub fn visible_alignment(&self) -> (u32, u32) {
		self.visible_alignment
	}

	/// Checks that the driver encodes a `width` by `height` frame.
	///
	/// # Errors
	///
	/// Fails naming the bound that the frame, at the size it is coded at, breaks.
	pub fn check(&self, width: u32, height: u32) -> anyhow::Result<()> {
		let (x, y) = self.visible_alignment;
		anyhow::ensure!(
			width.is_multiple_of(x) && height.is_multiple_of(y),
			"AV1 needs a visible size aligned to {x}x{y} on this driver, got {width}x{height}"
		);
		let round = |size: u32, to: u32| size.checked_next_multiple_of(to).unwrap_or(u32::MAX);
		let coded = (round(width, self.round.0), round(height, self.round.1));
		let at = match coded == (width, height) {
			true => String::new(),
			false => format!(" (coded {}x{})", coded.0, coded.1),
		};
		for (axis, size, min, max) in [
			("width", coded.0, self.min_width, self.max_width),
			("height", coded.1, self.min_height, self.max_height),
		] {
			if let Some(min) = min.filter(|&min| size < min) {
				anyhow::bail!("a {width}x{height} frame{at} is under the driver's minimum encode {axis} of {min}");
			}
			if let Some(max) = max.filter(|&max| size > max) {
				anyhow::bail!("a {width}x{height} frame{at} is over the driver's maximum encode {axis} of {max}");
			}
		}
		if let Some(max) = self
			.max_area
			.filter(|&max| u64::from(coded.0) * u64::from(coded.1) > max)
		{
			anyhow::bail!("a {width}x{height} frame{at} exceeds the AV1 single-tile area of {max} pixels");
		}
		Ok(())
	}
}

/// Returns the frame sizes `display`'s driver encodes `codec` at, which is what [`Encoder::new`] checks of a render node.
///
/// # Errors
///
/// Fails when the driver offers neither the full nor the low-power Main
/// profile encode entrypoint for `codec`, refuses an encode config for it, or
/// cannot be asked, and for H.265 or AV1 when it requires a coding tool this encoder
/// does not write.
pub fn probe(display: &Display, codec: Codec) -> anyhow::Result<Limits> {
	let entrypoint = encode_entrypoint(display, codec)?;
	if codec == Codec::Av1 {
		av1::Tools::query(display, entrypoint)?;
	}
	let attrs = vec![VAConfigAttrib {
		type_: VAConfigAttribType::VAConfigAttribRTFormat,
		value: VA_RT_FORMAT_YUV420,
	}];
	let va_config = display
		.create_config(attrs, profile(codec), entrypoint)
		.map_err(|e| anyhow::anyhow!("create {codec:?} encode config: {e:?}"))?;
	let surface_attributes = va_config
		.query_surface_attributes()
		.map_err(|e| anyhow::anyhow!("query {codec:?} encode surface attributes: {e:?}"))?;
	limits(display, codec, entrypoint, &surface_attributes)
}

/// Returns the [`Limits`] from the surface attributes for `codec` at `entrypoint`.
fn limits(
	display: &Display,
	codec: Codec,
	entrypoint: VAEntrypoint::Type,
	surface_attributes: &[bindings::VASurfaceAttrib],
) -> anyhow::Result<Limits> {
	let bound = |type_: VASurfaceAttribType::Type| {
		surface_attrib_i32(surface_attributes, type_)
			.and_then(|value| u32::try_from(value).ok())
			.filter(|&value| value > 0)
	};
	let (min_width, min_height, max_width, max_height) = (
		bound(VASurfaceAttribType::VASurfaceAttribMinWidth),
		bound(VASurfaceAttribType::VASurfaceAttribMinHeight),
		bound(VASurfaceAttribType::VASurfaceAttribMaxWidth),
		bound(VASurfaceAttribType::VASurfaceAttribMaxHeight),
	);
	let (max_width, max_area) = if codec == Codec::Av1 {
		(
			Some(max_width.unwrap_or(av1::MAX_TILE_WIDTH).min(av1::MAX_TILE_WIDTH)),
			Some(av1::MAX_TILE_AREA),
		)
	} else {
		(max_width, None)
	};
	let (round, visible_alignment) = match codec {
		Codec::H264 => ((1, 1), (1, 1)),
		Codec::H265 => (h265::round(display, entrypoint, surface_attributes)?, (1, 1)),
		Codec::Av1 => {
			let align = alignment(surface_attributes);
			(av1::round(align), align)
		}
	};
	Ok(Limits {
		min_width,
		min_height,
		max_width,
		max_height,
		max_area,
		round,
		visible_alignment,
	})
}

/// Returns the surface alignment the driver encodes at, in samples across and down: 1 where it names none.
///
/// AV1 has no conformance window, so visible dimensions must be aligned and
/// cannot rely on cropping driver-rounded output. For H.264 and H.265, radeonsi
/// encodes a picture rounded up to it (64 by 16) and rewrites the SPS at that
/// size while keeping its conformance window.
fn alignment(attrs: &[bindings::VASurfaceAttrib]) -> (u32, u32) {
	// VASurfaceAttribAlignmentStruct: log2 width in bits 0-3, log2 height in bits 4-7.
	match surface_attrib_i32(attrs, VASurfaceAttribType::VASurfaceAttribAlignmentSize) {
		Some(value) => (1 << (value & 0xf), 1 << ((value >> 4) & 0xf)),
		None => (1, 1),
	}
}

fn surface_attrib_i32(attrs: &[bindings::VASurfaceAttrib], attr_type: VASurfaceAttribType::Type) -> Option<i32> {
	attrs
		.iter()
		.find(|attr| attr.type_ == attr_type && attr.value.type_ == VAGenericValueType::VAGenericValueTypeInteger)
		// The tag selects the initialized integer member of the union.
		.map(|attr| unsafe { attr.value.value.i })
}

/// Returns the VA profile `codec` is encoded in.
fn profile(codec: Codec) -> VAProfile::Type {
	match codec {
		Codec::H264 => VAProfile::VAProfileH264Main,
		Codec::H265 => h265::PROFILE,
		Codec::Av1 => VAProfile::VAProfileAV1Profile0,
	}
}

/// Returns the entrypoint to encode `codec` with: the full one, or the low-power one where it is all there is.
///
/// Some Intel parts expose encode only through `VAEntrypointEncSliceLP`.
fn encode_entrypoint(display: &Display, codec: Codec) -> anyhow::Result<VAEntrypoint::Type> {
	let entrypoints = display
		.query_config_entrypoints(profile(codec))
		.map_err(|e| anyhow::anyhow!("query {codec:?} Main entrypoints: {e:?}"))?;
	[VAEntrypoint::VAEntrypointEncSlice, VAEntrypoint::VAEntrypointEncSliceLP]
		.into_iter()
		.find(|entrypoint| entrypoints.contains(entrypoint))
		.ok_or_else(|| anyhow::anyhow!("the device has no {codec:?} Main encode entrypoint"))
}

/// Returns the bits of attribute `type_` the driver offers for encoding `codec`, or none when it does not say.
fn config_attribute(
	display: &Display,
	codec: Codec,
	entrypoint: VAEntrypoint::Type,
	type_: VAConfigAttribType::Type,
) -> u32 {
	let mut attrs = [VAConfigAttrib { type_, value: 0 }];
	if display
		.get_config_attributes(profile(codec), entrypoint, &mut attrs)
		.is_err()
		|| attrs[0].value & VA_ATTRIB_NOT_SUPPORTED != 0
	{
		return 0;
	}
	attrs[0].value
}

/// Returns the lowest H.264 level, from 4 up, whose frame size, frame shape, and macroblock rate
/// cover the stream.
///
/// Only those limits: the level's maximum bitrate is not checked.
///
/// Level 4 is the floor because it was the fixed level before, and decoders
/// take the DPB size from `max_dec_frame_buffering` rather than from the level,
/// so a lower one would buy nothing. Above 1080p (a 1440p or 4K screen share) a
/// fixed level 4 would declare a stream its decoder may refuse.
fn level(width: u32, height: u32, framerate: u32) -> Option<Level> {
	// H.264 Table A-1: (level, MaxMBPS, MaxFS).
	const LEVELS: [(Level, u64, u64); 8] = [
		(Level::L4, 245_760, 8_192),
		(Level::L4_2, 522_240, 8_704),
		(Level::L5, 589_824, 22_080),
		(Level::L5_1, 983_040, 36_864),
		(Level::L5_2, 2_073_600, 36_864),
		(Level::L6, 4_177_920, 139_264),
		(Level::L6_1, 8_355_840, 139_264),
		(Level::L6_2, 16_711_680, 139_264),
	];
	let (width_mbs, height_mbs) = (u64::from(width.div_ceil(16)), u64::from(height.div_ceil(16)));
	let frame = width_mbs * height_mbs;
	let rate = frame * u64::from(framerate.max(1));
	// A.3.1 also bounds each side: PicWidthInMbs² and FrameHeightInMbs² <= 8 * MaxFS.
	let side = width_mbs.max(height_mbs);
	LEVELS
		.into_iter()
		.find(|&(_, max_rate, max_frame)| frame <= max_frame && side * side <= 8 * max_frame && rate <= max_rate)
		.map(|(level, _, _)| level)
}

/// Returns the HRD buffer in bits for `bitrate`: [`HRD_FRAMES`] frames of it.
fn hrd_size(bitrate: u32, framerate: u32) -> u32 {
	(u64::from(bitrate) * u64::from(HRD_FRAMES) / u64::from(framerate.max(1))).min(u64::from(u32::MAX)) as u32
}

/// Returns the coded buffer size in bytes for a `size` picture: twice its raw
/// NV12 macroblocks plus 64 KiB of headers, as FFmpeg sizes it.
///
/// No bitrate bounds a picture: rate control lets one run over, and a driver
/// that runs out of buffer can return the truncated picture as if whole, as
/// radeonsi does. A 4K noise keyframe at QP 8 codes to about 15 MB, inside
/// this 25 MB.
///
/// # Errors
///
/// Fails when the size does not fit a `usize`.
fn coded_size(size: (u32, u32)) -> anyhow::Result<usize> {
	let macroblocks = |n: u32| n.checked_next_multiple_of(16).and_then(|n| usize::try_from(n).ok());
	macroblocks(size.0)
		.zip(macroblocks(size.1))
		.and_then(|(width, height)| width.checked_mul(height)?.checked_mul(3)?.checked_add(1 << 16))
		.ok_or_else(|| anyhow::anyhow!("no coded buffer holds a {}x{} picture", size.0, size.1))
}

/// Allocates the input slots for pictures of `config`'s size, their coded buffers on `context`,
/// and the reconstructed surfaces of the coded `size`.
fn ring(
	display: &Display,
	context: &Rc<Context>,
	config: &Config,
	size: (u32, u32),
) -> anyhow::Result<(VecDeque<Slot>, Vec<Surface<()>>)> {
	let depth = config.queue_depth.get();
	let slots = (0..depth)
		.map(|_| {
			Ok(Slot {
				input: make_surface(display, (config.width, config.height))?,
				staging: None,
				coded: context
					.create_enc_coded(coded_size(size)?)
					.context("create VA coded buffer")?,
				job: None,
			})
		})
		.collect::<anyhow::Result<_>>()?;
	// The oldest job may still read the reconstruction immediately before it.
	let recon = (0..=depth)
		.map(|_| make_surface(display, size))
		.collect::<anyhow::Result<_>>()?;
	Ok((slots, recon))
}

/// Allocate one NV12 encode surface.
fn make_surface(display: &Display, (width, height): (u32, u32)) -> anyhow::Result<Surface<()>> {
	display
		.create_surface(
			VA_RT_FORMAT_YUV420,
			Some(VA_FOURCC_NV12),
			width,
			height,
			Some(UsageHint::USAGE_HINT_ENCODER),
			(),
		)
		.map_err(|e| anyhow::anyhow!("create surface: {e:?}"))
}

/// Uploads tightly-packed NV12 into `surface` through an image in `format`,
/// honoring the image's per-plane offsets and pitches, without reading the
/// surface back first.
fn upload_nv12(
	format: VAImageFormat,
	surface: &mut Surface<()>,
	staging: &mut Option<crate::image::Created>,
	data: &[u8],
) -> anyhow::Result<()> {
	let (width, height) = surface.size();
	let (w, h) = (width as usize, height as usize);
	let luma = w * h;
	let expected = luma + w * (h / 2);
	if data.len() < expected {
		anyhow::bail!("NV12 frame is {} bytes, {width}x{height} needs {expected}", data.len());
	}

	let mut image =
		ImageMut::staged(surface, format, staging.take()).map_err(|e| anyhow::anyhow!("create image: {e:?}"))?;
	let va_image = *image.image();
	let dest: &mut [u8] = image.as_mut();
	let planes = [(&data[..luma], h), (&data[luma..expected], h / 2)];
	for (plane, (src, rows)) in planes.into_iter().enumerate() {
		let (offset, pitch) = (va_image.offsets[plane] as usize, va_image.pitches[plane] as usize);
		fill_plane(dest, offset, pitch, src, w, rows)?;
	}
	*staging = Some(image.submit()?);
	Ok(())
}

/// Copies `rows` rows of `width` bytes from tightly packed `src` into the image
/// plane at `offset` with `pitch` bytes per row, failing when the plane does
/// not hold them.
fn fill_plane(
	dst: &mut [u8],
	offset: usize,
	pitch: usize,
	src: &[u8],
	width: usize,
	rows: usize,
) -> anyhow::Result<()> {
	if width == 0 {
		return Ok(());
	}
	crate::image::validate_strided_plane(dst.len(), offset, pitch, width, rows)?;
	for (row, src) in src.chunks_exact(width).take(rows).enumerate() {
		let start = offset + row * pitch;
		dst[start..start + width].copy_from_slice(src);
	}
	Ok(())
}

/// Build the SPS/PPS for a low-latency IPPP stream. Ported from
/// discord/cros-codecs `LowDelayH264Delegate::new_sequence` (BSD-3-Clause).
///
/// Fails when the frame is larger than the highest level allows.
fn build_sps_pps(config: &Config) -> anyhow::Result<(Sps, Pps)> {
	let (primaries, transfer, matrix) = config.color.vui();
	let vui = Vui {
		aspect_ratio: Some(AspectRatio {
			idc: 1, // 1:1, square samples (Table E-1)
			sar_width: 0,
			sar_height: 0,
		}),
		overscan_appropriate: None,
		video_signal: Some(VideoSignal {
			video_format: 5, // unspecified, what a decoder infers when it is absent
			full_range: config.color.full_range,
			colour: Some(Colour {
				primaries,
				transfer,
				matrix,
			}),
		}),
		chroma_loc: None,
		timing: Some(Timing {
			num_units_in_tick: 1,
			// A frame rate of 0 (unknown) writes 1, as the H.265 VUI does, since a zero time_scale is invalid.
			time_scale: config.framerate.max(1) * 2,
			fixed_frame_rate: false,
		}),
		nal_hrd: None,
		vcl_hrd: None,
		low_delay_hrd: false,
		pic_struct_present: false,
		// E.2.1's inferred values, but for the reordering and buffering an IPPP
		// stream needs.
		restriction: Some(Restriction {
			motion_vectors_over_pic_boundaries: true,
			max_bytes_per_pic_denom: 2,
			max_bits_per_mb_denom: 1,
			log2_max_mv_length_horizontal: 16,
			log2_max_mv_length_vertical: 16,
			max_num_reorder_frames: 0,
			max_dec_frame_buffering: 1,
		}),
	};
	let level = level(config.width, config.height, config.framerate).ok_or_else(|| {
		anyhow::anyhow!(
			"H.264 {}x{} at {} fps exceeds Level 6.2",
			config.width,
			config.height,
			config.framerate
		)
	})?;
	let sps = SpsBuilder::new(Profile::Main, level)
		.log2_max_frame_num(LIMIT.ilog2() as u8)
		.pic_order_cnt(PicOrderCnt::Lsb {
			log2_max_lsb: (LIMIT * 2).ilog2() as u8,
		})
		.max_num_ref_frames(1)
		.resolution(config.width, config.height)
		.vui(vui)
		.build()
		.context("build the SPS")?;

	let pps = PpsBuilder::new(&sps)
		.entropy_coding_mode(true)
		.deblocking_filter_control_present(true)
		.build()
		.context("build the PPS")?;

	Ok((sps, pps))
}

/// Adds the parameter buffers of one H.264 picture, then the packed headers the driver takes: the SPS and PPS on an IDR, and the slice header.
fn h264_buffers<T>(
	picture_out: &mut Picture<crate::PictureNew, T>,
	sps: &Sps,
	pps: &Pps,
	picture: &PictureInfo<'_>,
	packed: u32,
) -> anyhow::Result<()> {
	let meta = FrameMeta::new(picture.count);
	// Every picture is a short-term reference, an IDR the strongest.
	let (slice_type, nal) = match picture.idr {
		true => (
			SliceType::I,
			NaluHeader {
				ref_idc: 3,
				type_: NaluType::SliceIdr,
			},
		),
		false => (
			SliceType::P,
			NaluHeader {
				ref_idc: 1,
				type_: NaluType::Slice,
			},
		),
	};
	let mut builder = SliceHeaderBuilder::new(sps, pps, slice_type)
		.frame_num(meta.frame_num)
		.pic_order_cnt_lsb(meta.poc % (LIMIT * 2));
	if picture.idr {
		// Only consecutive IDRs must differ.
		builder = builder.idr_pic_id(picture.idr_id % 2);
	}
	let header = builder.build(nal).context("build the slice header")?;
	let macroblocks = sps.width_mbs * sps.height_mbs;
	let reference = picture
		.reference
		.map(|reference| (reference.surface, FrameMeta::new(reference.count)));

	let sequence = build_enc_seq_param(sps, picture.bitrate, LIMIT, 0);
	let pic = build_enc_pic_param(pps, picture.coded, picture.recon, meta, picture.idr, reference);
	let slice = build_enc_slice_param(pps, &header, reference, macroblocks);
	picture_out.add_param(&sequence)?;
	picture_out.add_param(&pic)?;
	picture_out.add_param(&slice)?;
	if picture.idr && packed & VA_ENC_PACKED_HEADER_SEQUENCE != 0 {
		packed_parameter_sets(picture_out, sps, pps)?;
	}
	if packed & VA_ENC_PACKED_HEADER_SLICE != 0 {
		let mut out = Vec::new();
		let trailing = header
			.write(nal, sps, pps, &mut out)
			.context("write the slice header")?;
		// The slice data follows the header's last bit, not its padded last byte.
		let bits = out.len() * 8 - usize::from(trailing);
		packed_header(picture_out, VAEncPackedHeaderType::VAEncPackedHeaderSlice, &out, bits)?;
	}
	Ok(())
}

/// Adds the SPS and PPS as packed headers, which go out with every IDR.
fn packed_parameter_sets<T>(picture: &mut Picture<crate::PictureNew, T>, sps: &Sps, pps: &Pps) -> anyhow::Result<()> {
	let mut sps_nal = Vec::new();
	sps.write(3, &mut sps_nal).context("write the SPS")?;
	let mut pps_nal = Vec::new();
	pps.write(3, &mut pps_nal).context("write the PPS")?;

	packed_header(
		picture,
		VAEncPackedHeaderType::VAEncPackedHeaderSequence,
		&sps_nal,
		sps_nal.len() * 8,
	)?;
	packed_header(
		picture,
		VAEncPackedHeaderType::VAEncPackedHeaderPicture,
		&pps_nal,
		pps_nal.len() * 8,
	)?;
	Ok(())
}

fn build_invalid_pic() -> bindings::VAPictureH264 {
	bindings::VAPictureH264 {
		picture_id: VA_INVALID_ID,
		frame_idx: 0,
		flags: VA_PICTURE_H264_INVALID,
		TopFieldOrderCnt: 0,
		BottomFieldOrderCnt: 0,
		va_reserved: Default::default(),
	}
}

fn build_h264_pic(surface_id: u32, meta: FrameMeta) -> bindings::VAPictureH264 {
	bindings::VAPictureH264 {
		picture_id: surface_id,
		frame_idx: meta.frame_num,
		flags: VA_PICTURE_H264_SHORT_TERM_REFERENCE,
		TopFieldOrderCnt: meta.poc as i32,
		BottomFieldOrderCnt: meta.poc as i32,
		va_reserved: Default::default(),
	}
}

/// Ported from cros-codecs `build_enc_seq_param` (BSD-3-Clause).
fn build_enc_seq_param(
	sps: &Sps,
	bits_per_second: u32,
	intra_period: u32,
	ip_period: u32,
) -> bindings::VAEncSequenceParameterBufferH264 {
	let PicOrderCnt::Lsb { log2_max_lsb } = sps.pic_order_cnt else {
		unreachable!("build_sps_pps writes picture order count type 0")
	};
	let seq_fields = {
		let mut bits = bindings::_VAEncSequenceParameterBufferH264__bindgen_ty_1__bindgen_ty_1::default();
		bits.set_chroma_format_idc(1);
		bits.set_frame_mbs_only_flag(1);
		bits.set_mb_adaptive_frame_field_flag(0);
		bits.set_seq_scaling_matrix_present_flag(sps.scaling.is_some() as u32);
		bits.set_direct_8x8_inference_flag(sps.direct_8x8_inference as u32);
		bits.set_log2_max_frame_num_minus4(u32::from(sps.log2_max_frame_num - 4));
		bits.set_pic_order_cnt_type(0);
		bits.set_log2_max_pic_order_cnt_lsb_minus4(u32::from(log2_max_lsb - 4));
		bits.set_delta_pic_order_always_zero_flag(0);
		bindings::_VAEncSequenceParameterBufferH264__bindgen_ty_1 { bits }
	};

	let vui = sps.vui.as_ref();
	let aspect_ratio = vui.and_then(|vui| vui.aspect_ratio);
	let timing = vui.and_then(|vui| vui.timing);
	let restriction = vui.and_then(|vui| vui.restriction);
	let vui_fields = {
		let mut bits = bindings::_VAEncSequenceParameterBufferH264__bindgen_ty_2__bindgen_ty_1::default();
		bits.set_aspect_ratio_info_present_flag(aspect_ratio.is_some() as u32);
		bits.set_timing_info_present_flag(timing.is_some() as u32);
		bits.set_bitstream_restriction_flag(restriction.is_some() as u32);
		bits.set_log2_max_mv_length_horizontal(restriction.map_or(0, |r| u32::from(r.log2_max_mv_length_horizontal)));
		bits.set_log2_max_mv_length_vertical(restriction.map_or(0, |r| u32::from(r.log2_max_mv_length_vertical)));
		bits.set_fixed_frame_rate_flag(timing.is_some_and(|t| t.fixed_frame_rate) as u32);
		bits.set_low_delay_hrd_flag(vui.is_some_and(|v| v.low_delay_hrd) as u32);
		bits.set_motion_vectors_over_pic_boundaries_flag(
			restriction.is_some_and(|r| r.motion_vectors_over_pic_boundaries) as u32,
		);
		bindings::_VAEncSequenceParameterBufferH264__bindgen_ty_2 { bits }
	};

	// The parser bounds the frame to 1055 macroblocks a side.
	bindings::VAEncSequenceParameterBufferH264 {
		seq_parameter_set_id: sps.id,
		level_idc: sps.level.value(),
		intra_period,
		intra_idr_period: intra_period,
		ip_period,
		bits_per_second,
		max_num_ref_frames: u32::from(sps.max_num_ref_frames),
		picture_width_in_mbs: sps.width_mbs as u16,
		picture_height_in_mbs: sps.height_mbs as u16,
		seq_fields,
		bit_depth_luma_minus8: 0,
		bit_depth_chroma_minus8: 0,
		num_ref_frames_in_pic_order_cnt_cycle: 0,
		offset_for_non_ref_pic: 0,
		offset_for_top_to_bottom_field: 0,
		offset_for_ref_frame: [0; 256],
		// Crop units are two luma samples in 4:2:0.
		frame_cropping_flag: u8::from(sps.crop.is_some()),
		frame_crop_left_offset: sps.crop.map_or(0, |crop| crop.left / 2),
		frame_crop_right_offset: sps.crop.map_or(0, |crop| crop.right / 2),
		frame_crop_top_offset: sps.crop.map_or(0, |crop| crop.top / 2),
		frame_crop_bottom_offset: sps.crop.map_or(0, |crop| crop.bottom / 2),
		vui_parameters_present_flag: u8::from(vui.is_some()),
		vui_fields,
		aspect_ratio_idc: aspect_ratio.map_or(0, |a| a.idc),
		sar_width: aspect_ratio.map_or(0, |a| u32::from(a.sar_width)),
		sar_height: aspect_ratio.map_or(0, |a| u32::from(a.sar_height)),
		num_units_in_tick: timing.map_or(0, |t| t.num_units_in_tick),
		time_scale: timing.map_or(0, |t| t.time_scale),
		va_reserved: Default::default(),
	}
}

/// Ported from cros-codecs `build_enc_pic_param` (BSD-3-Clause).
fn build_enc_pic_param(
	pps: &Pps,
	coded: &EncCodedBuffer,
	recon_id: u32,
	meta: FrameMeta,
	is_idr: bool,
	reference: Option<(u32, FrameMeta)>,
) -> bindings::VAEncPictureParameterBufferH264 {
	let pic_fields = {
		let mut bits = bindings::_VAEncPictureParameterBufferH264__bindgen_ty_1__bindgen_ty_1::default();
		bits.set_idr_pic_flag(is_idr as u32);
		bits.set_reference_pic_flag(1);
		bits.set_entropy_coding_mode_flag(pps.entropy_coding_mode as u32);
		bits.set_weighted_pred_flag(pps.weighted_pred as u32);
		bits.set_weighted_bipred_idc(u32::from(pps.weighted_bipred_idc));
		bits.set_constrained_intra_pred_flag(pps.constrained_intra_pred as u32);
		bits.set_transform_8x8_mode_flag(pps.transform_8x8_mode as u32);
		bits.set_deblocking_filter_control_present_flag(pps.deblocking_filter_control_present as u32);
		bits.set_redundant_pic_cnt_present_flag(pps.redundant_pic_cnt_present as u32);
		bits.set_pic_order_present_flag(0);
		bits.set_pic_scaling_matrix_present_flag(pps.scaling.is_some() as u32);
		bindings::_VAEncPictureParameterBufferH264__bindgen_ty_1 { bits }
	};

	let curr_pic = build_h264_pic(recon_id, meta);
	let mut reference_frames = [build_invalid_pic(); 16];
	if let Some((id, m)) = reference {
		reference_frames[0] = build_h264_pic(id, m);
	}

	// The parser bounds each value to the VA field's range.
	bindings::VAEncPictureParameterBufferH264 {
		CurrPic: curr_pic,
		ReferenceFrames: reference_frames,
		coded_buf: coded.id(),
		pic_parameter_set_id: pps.id,
		seq_parameter_set_id: pps.sps_id,
		last_picture: 0,
		frame_num: meta.frame_num as u16,
		pic_init_qp: pps.pic_init_qp as u8,
		num_ref_idx_l0_active_minus1: pps.num_ref_idx_l0_default_active - 1,
		num_ref_idx_l1_active_minus1: pps.num_ref_idx_l1_default_active - 1,
		chroma_qp_index_offset: pps.chroma_qp_index_offset as i8,
		second_chroma_qp_index_offset: pps.second_chroma_qp_index_offset as i8,
		pic_fields,
		va_reserved: Default::default(),
	}
}

/// Ported from cros-codecs `build_enc_slice_param` (BSD-3-Clause), simplified for
/// IPPP (no weighted prediction, single reference in list 0).
fn build_enc_slice_param(
	pps: &Pps,
	header: &SliceHeader,
	reference: Option<(u32, FrameMeta)>,
	num_macroblocks: u32,
) -> bindings::VAEncSliceParameterBufferH264 {
	let mut ref_pic_list_0 = [build_invalid_pic(); 32];
	if let Some((id, m)) = reference {
		ref_pic_list_0[0] = build_h264_pic(id, m);
	}
	let ref_pic_list_1 = [build_invalid_pic(); 32];

	// The header holds the counts in effect, the PPS's defaults unless it
	// overrides them; an I slice uses neither, and no B slice is written.
	let override_counts =
		header.slice_type == SliceType::P && header.num_ref_idx_l0_active != pps.num_ref_idx_l0_default_active;
	let (l0, l1) = match override_counts {
		true => (header.num_ref_idx_l0_active, header.num_ref_idx_l1_active),
		false => (pps.num_ref_idx_l0_default_active, pps.num_ref_idx_l1_default_active),
	};

	// The parser bounds each value to the VA field's range.
	bindings::VAEncSliceParameterBufferH264 {
		macroblock_address: header.first_mb_in_slice,
		num_macroblocks,
		macroblock_info: VA_INVALID_ID,
		slice_type: header.slice_type_raw % 5,
		pic_parameter_set_id: pps.id,
		idr_pic_id: header.idr_pic_id.unwrap_or(0) as u16,
		pic_order_cnt_lsb: header.pic_order_cnt_lsb as u16,
		delta_pic_order_cnt_bottom: header.delta_pic_order_cnt_bottom,
		delta_pic_order_cnt: header.delta_pic_order_cnt,
		direct_spatial_mv_pred_flag: header.direct_spatial_mv_pred as u8,
		num_ref_idx_active_override_flag: override_counts as u8,
		num_ref_idx_l0_active_minus1: l0.saturating_sub(1),
		num_ref_idx_l1_active_minus1: l1.saturating_sub(1),
		RefPicList0: ref_pic_list_0,
		RefPicList1: ref_pic_list_1,
		luma_log2_weight_denom: 0,
		chroma_log2_weight_denom: 0,
		luma_weight_l0_flag: 0,
		luma_weight_l0: [0i16; 32],
		luma_offset_l0: [0i16; 32],
		chroma_weight_l0_flag: 0,
		chroma_weight_l0: [[0i16; 2]; 32],
		chroma_offset_l0: [[0i16; 2]; 32],
		luma_weight_l1_flag: 0,
		luma_weight_l1: [0i16; 32],
		luma_offset_l1: [0i16; 32],
		chroma_weight_l1_flag: 0,
		chroma_weight_l1: [[0i16; 2]; 32],
		chroma_offset_l1: [[0i16; 2]; 32],
		cabac_init_idc: header.cabac_init_idc,
		slice_qp_delta: (header.slice_qp - pps.pic_init_qp) as i8,
		disable_deblocking_filter_idc: header.disable_deblocking_filter_idc,
		slice_alpha_c0_offset_div2: header.slice_alpha_c0_offset_div2 as i8,
		slice_beta_offset_div2: header.slice_beta_offset_div2 as i8,
		va_reserved: Default::default(),
	}
}

/// Adds the parameter and data buffers for a complete packed header, including any emulation prevention.
fn packed_header<T>(
	picture: &mut Picture<crate::PictureNew, T>,
	kind: VAEncPackedHeaderType::Type,
	data: &[u8],
	bits: usize,
) -> anyhow::Result<()> {
	let param = bindings::VAEncPackedHeaderParameterBuffer {
		type_: kind,
		bit_length: u32::try_from(bits)?,
		has_emulation_bytes: 1,
		va_reserved: Default::default(),
	};
	picture.add_param(&param)?;
	picture.add_bytes(bindings::VABufferType::VAEncPackedHeaderDataBufferType, data)?;
	Ok(())
}

#[cfg(test)]
mod test;

#[cfg(test)]
mod tests {
	use std::path::PathBuf;
	use std::process::Command;

	use super::*;
	use crate::dmabuf::DmaBuf;
	use crate::testing::{blank_surface, ffmpeg_decode, image_format, nv12_frame, surface_with, temp_path};
	use crate::{VA_FOURCC_BGRX, VA_RT_FORMAT_RGB32, VA_RT_FORMAT_YUV420};

	// A size every driver encodes: radeonsi's H.265 minimum on VCN 5 is 384 wide.
	const WIDTH: u32 = 640;
	const HEIGHT: u32 = 480;
	const CODECS: [Codec; 2] = [Codec::H264, Codec::H265];

	fn config(codec: Codec) -> Config {
		Config {
			codec,
			..crate::testing::encode_config(WIDTH, HEIGHT, 2_000_000, 30)
		}
	}

	/// Opens an encoder for `config`, on the node under test unless it names one.
	fn encoder(config: Config) -> Encoder {
		Encoder::new(Config {
			device: config.device.clone().or_else(|| Some(crate::testing::device())),
			..config
		})
		.expect("open the VA-API encoder")
	}

	/// The NAL unit types that open an IDR access unit: the IDR slice, then the parameter sets it carries.
	fn idr_types(codec: Codec) -> (u8, &'static [u8]) {
		match codec {
			Codec::H264 => (5, &[7, 8]),
			Codec::H265 => (19, &[32, 33, 34]),
			Codec::Av1 => unreachable!("Annex B only"),
		}
	}

	/// Asks ffprobe for the stream properties in `entries`.
	fn ffprobe(codec: Codec, stream: &[u8], entries: &str) -> Option<String> {
		let path = temp_path(codec);
		std::fs::write(&path, stream).expect("write the elementary stream");
		let output = Command::new("ffprobe")
			.args(["-v", "error", "-show_entries", entries, "-of", "csv=p=0"])
			.arg(&path)
			.output()
			.ok();
		let _ = std::fs::remove_file(&path);
		Some(String::from_utf8(output?.stdout).ok()?.trim().to_string())
	}

	/// Returns the peak signal-to-noise ratio of the luma planes, in dB.
	pub(super) fn luma_psnr(a: &[u8], b: &[u8], width: u32, height: u32) -> f64 {
		let len = (width * height) as usize;
		let mse = a[..len]
			.iter()
			.zip(&b[..len])
			.map(|(&x, &y)| (x as f64 - y as f64).powi(2))
			.sum::<f64>()
			/ len as f64;
		10.0 * (255.0f64.powi(2) / mse.max(1e-9)).log10()
	}

	/// Returns the mean of the samples in a rectangle of one plane.
	fn mean(
		plane: &[u8],
		stride: usize,
		(x0, y0, x1, y1): (usize, usize, usize, usize),
		step: usize,
		at: usize,
	) -> f64 {
		let mut sum = 0.0;
		let mut count = 0.0;
		for y in y0..y1 {
			for x in x0..x1 {
				sum += plane[y * stride + x * step + at] as f64;
				count += 1.0;
			}
		}
		sum / count
	}

	/// Returns the NAL unit types in an Annex-B access unit.
	fn nal_types(codec: Codec, unit: &[u8]) -> Vec<u8> {
		let mut types = Vec::new();
		let mut i = 0;
		while i + 3 < unit.len() {
			if unit[i..i + 3] == [0, 0, 1] {
				types.push(match codec {
					Codec::H264 => unit[i + 3] & 0x1f,
					Codec::H265 => (unit[i + 3] >> 1) & 0x3f,
					Codec::Av1 => unreachable!("Annex B only"),
				});
				i += 3;
			}
			i += 1;
		}
		types
	}

	/// Returns an NV12 surface holding `nv12_frame`, exported as a DMA-BUF.
	fn nv12_dmabuf(display: &Display, (width, height): (u32, u32), step: u32) -> DmaBuf {
		let mut surface = blank_surface(display, VA_FOURCC_NV12, VA_RT_FORMAT_YUV420, (width, height));
		let format = image_format(display, VA_FOURCC_NV12);
		let mut staging = None;
		upload_nv12(format, &mut surface, &mut staging, &nv12_frame(width, height, step)).expect("upload");
		surface.sync().unwrap();
		DmaBuf::from_prime(surface.export_prime().expect("export the surface")).expect("one object")
	}

	/// With no node named, the encoder opens one that encodes its codec and
	/// records which. A named node is used or refused, never swapped for another.
	#[test]
	#[ignore = "requires a VA-API render node"]
	fn the_render_node_is_found_or_named() {
		for codec in CODECS {
			let encoder = Encoder::new(config(codec)).expect("open the VA-API encoder");
			let device = encoder.config().device.clone().expect("the picked node is recorded");
			let display = Display::open_drm_display(&device).expect("reopen the picked node");
			probe(&display, codec).expect("the picked node encodes the codec");

			let named = Config {
				device: Some(PathBuf::from("/dev/null")),
				..config(codec)
			};
			assert!(
				Encoder::new(named).is_err(),
				"a named node that is not a render node was swapped for one that is"
			);
		}
	}

	/// CPU NV12 in, a stream out that an independent decoder reads back as the
	/// same pictures, at a size that is whole coding blocks and at one that is not.
	#[test]
	#[ignore = "requires a VA-API render node and FFmpeg"]
	fn nv12_round_trips_through_a_software_decoder() {
		for codec in CODECS {
			for (width, height) in [(WIDTH, HEIGHT), (852, 478)] {
				let mut encoder = encoder(Config {
					width,
					height,
					..config(codec)
				});
				let mut stream = Vec::new();
				let mut frames = Vec::new();
				for step in 0..10 {
					let frame = nv12_frame(width, height, step);
					stream.extend(encoder.encode_nv12(&frame, false).expect("encode").data);
					frames.push(frame);
				}
				let decoded = ffmpeg_decode(codec, &stream);
				let len = frames[0].len();
				assert_eq!(
					decoded.len(),
					len * frames.len(),
					"{codec:?} at {width}x{height}: ffmpeg decoded a different count or size"
				);
				for (index, frame) in frames.iter().enumerate() {
					let psnr = luma_psnr(frame, &decoded[index * len..], width, height);
					assert!(
						psnr > 35.0,
						"{codec:?} at {width}x{height}: picture {index} decoded at {psnr:.1} dB"
					);
				}
			}
		}
	}

	/// A picture the driver cut off at the end of the coded buffer is refused,
	/// whichever segment says so, and segments are joined in order otherwise.
	#[test]
	fn a_truncated_picture_is_refused() {
		let mut joined = Vec::new();
		concat_coded([(0, &[1, 2][..]), (0, &[3][..])], &mut joined).expect("no overflow");
		assert_eq!(joined, [1, 2, 3]);

		let overflow = crate::bindings::VA_CODED_BUF_STATUS_SLICE_OVERFLOW_MASK;
		for statuses in [[overflow, 0], [0, overflow | 1]] {
			let segments = statuses.into_iter().zip([&[1u8][..], &[2u8][..]]);
			concat_coded(segments, &mut joined).expect_err("an overflow is refused");
		}
	}

	/// The worst picture there is, noise as a keyframe at a low QP, fits the
	/// coded buffer whole: radeonsi would return a cut-off one as if complete.
	#[test]
	#[ignore = "requires a VA-API render node and FFmpeg"]
	fn a_noise_keyframe_at_a_low_qp_decodes_whole() {
		let (width, height) = (1920, 1080);
		let mut seed = 0x2545_f491_u32;
		let noise: Vec<u8> = (0..width * height * 3 / 2)
			.map(|_| {
				seed ^= seed << 13;
				seed ^= seed >> 17;
				seed ^= seed << 5;
				seed as u8
			})
			.collect();
		for codec in CODECS {
			// A noisy iHD H.265 IDR can exceed its requested QP ceiling. Give
			// it a one-frame-per-second budget and prime the controller first so
			// the keyframe still exceeds the 1.5 MB buffer used by the old sizing.
			let (bitrate, framerate) = match codec {
				Codec::H265 => (6_000_000, 1),
				_ => (2_000_000, 30),
			};
			let mut config = crate::testing::encode_config(width, height, bitrate, 30);
			config.codec = codec;
			config.framerate = framerate;
			config.qp = Some(1..=8);
			let mut encoder = encoder(config);
			if codec == Codec::H265 {
				encoder.encode_nv12(&noise, true).expect("prime the rate controller");
			}
			let unit = encoder.encode_nv12(&noise, true).expect("encode").data;
			// Past the 1.5 MB the buffer used to be, so this checks the sizing.
			assert!(unit.len() > 2_000_000, "{codec:?}: only {} bytes", unit.len());
			let decoded = ffmpeg_decode(codec, &unit);
			assert_eq!(decoded.len(), noise.len(), "{codec:?}: ffmpeg decoded a different size");
			let psnr = luma_psnr(&noise, &decoded, width, height);
			assert!(psnr > 40.0, "{codec:?}: decoded at {psnr:.1} dB");
		}
	}

	/// The SPS names the color space the encoder was configured with.
	#[test]
	#[ignore = "requires a VA-API render node and FFmpeg"]
	fn the_stream_is_labelled_with_its_color_space() {
		for codec in codecs_with_av1() {
			for (color, expected) in [
				(Color::BT601, "tv,smpte170m"),
				(Color::BT709, "tv,bt709"),
				(
					Color {
						full_range: true,
						..Color::BT709
					},
					"pc,bt709",
				),
			] {
				let mut encoder = encoder(Config { color, ..config(codec) });
				let unit = encoder
					.encode_nv12(&nv12_frame(WIDTH, HEIGHT, 0), true)
					.expect("encode")
					.data;
				let found = ffprobe(codec, &unit, "stream=color_range,color_space").expect("run the FFmpeg tools");
				assert_eq!(found, expected, "{codec:?}");
			}
		}
	}

	/// A plane fills when its last row holds just the frame's width, not a
	/// whole pitch, and fails rather than panics when it holds less.
	#[test]
	fn a_plane_fills_up_to_its_last_byte_and_no_further() {
		let src = [1, 2, 3, 4, 5, 6];
		// Three rows of two bytes at a pitch of four, starting at offset one:
		// the last row ends at byte 1 + 2 * 4 + 2 = 11.
		let mut tight = [0; 11];
		fill_plane(&mut tight, 1, 4, &src, 2, 3).expect("the last row fits");
		assert_eq!(tight, [0, 1, 2, 0, 0, 3, 4, 0, 0, 5, 6]);

		assert!(fill_plane(&mut [0; 10], 1, 4, &src, 2, 3).is_err(), "a byte short");
		assert!(
			fill_plane(&mut [0; 16], 0, 1, &src, 2, 3).is_err(),
			"a pitch narrower than a row"
		);
		assert!(
			fill_plane(&mut [0; 4], 0, usize::MAX, &src, 2, 3).is_err(),
			"a pitch that overflows"
		);
		fill_plane(&mut [], 0, 4, &[], 2, 0).expect("no rows need no room");
	}

	/// A bound holds on the coded size, and an absent bound holds nothing back.
	#[test]
	fn limits_check_the_coded_size_against_each_bound() {
		let limits = Limits {
			min_width: Some(384),
			min_height: None,
			max_width: Some(4096),
			max_height: Some(2304),
			max_area: None,
			round: (64, 16),
			visible_alignment: (1, 1),
		};
		for (width, height) in [(384, 2), (322, 2304), (4096, 128)] {
			limits.check(width, height).expect("inside every bound");
		}
		for (width, height, named) in [
			(320, 240, "minimum encode width of 384"),
			(4098, 240, "maximum encode width of 4096"),
			(640, 2306, "maximum encode height of 2304"),
			(u32::MAX - 1, 240, "maximum encode width of 4096"),
		] {
			let err = limits.check(width, height).expect_err("outside a bound");
			assert!(err.to_string().contains(named), "{width}x{height}: {err:#}");
		}

		assert_eq!(limits.visible_alignment(), (1, 1));
		let av1 = Limits {
			max_area: Some(av1::MAX_TILE_AREA),
			max_height: Some(4096),
			round: (64, 64),
			..limits
		};
		for (w, h) in [(1440, 2560), (2176, 3840), (4096, 2304)] {
			av1.check(w, h).expect("fits one tile");
		}
		av1.check(4096, 2368).expect_err("one superblock row too many");
		av1.check(4034, 2306).expect_err("only the visible area fits");
		let aligned = Limits {
			visible_alignment: (64, 16),
			..av1
		};
		assert_eq!(aligned.visible_alignment(), (64, 16));
		aligned.check(640, 480).unwrap();
		aligned
			.check(852, 478)
			.expect_err("driver would change the visible size");

		let unknown = Limits {
			min_width: None,
			min_height: None,
			max_width: None,
			max_height: None,
			max_area: None,
			round: (1, 1),
			visible_alignment: (1, 1),
		};
		unknown.check(2, 2).expect("no bound to break");
		unknown.check(u32::MAX, u32::MAX).expect("no bound to break");
	}

	/// A frame whose coded width falls under the driver's minimum is refused
	/// naming it, and the narrowest frame coded at the minimum encodes, so the
	/// driver bounds the coded size rather than the frame's own.
	#[test]
	#[ignore = "requires a VA-API render node"]
	fn a_frame_under_the_minimum_width_is_refused_naming_it() {
		let display = crate::testing::display();
		let vendor = display.query_vendor_string().unwrap_or_default();
		for codec in CODECS {
			let limits = probe(&display, codec).unwrap_or_else(|e| panic!("{vendor}: no {codec:?} encoder: {e:#}"));
			eprintln!("{vendor} {codec:?}: {limits:?}");
			let min = limits.min_width.expect("the driver names a minimum width");
			// The widest frame coded under the minimum, and the narrowest coded at or above it.
			let step = limits.round.0.max(2);
			let (under, over) = ((min - 1) / step * step, min.next_multiple_of(step) - step + 2);
			let named = |width| Config {
				width,
				device: Some(crate::testing::device()),
				..config(codec)
			};
			if under > 0 {
				let err = Encoder::new(named(under))
					.err()
					.expect("a frame under the minimum is refused");
				let wanted = format!("minimum encode width of {min}");
				assert!(err.to_string().contains(&wanted), "{codec:?} {under} wide: {err:#}");
			}
			let mut encoder = Encoder::new(named(over)).unwrap_or_else(|e| panic!("{codec:?} {over} wide: {e:#}"));
			let frame = encoder.encode_nv12(&nv12_frame(over, HEIGHT, 0), true);
			assert!(
				!frame.expect("encode").data.is_empty(),
				"{codec:?} {over} wide coded nothing"
			);
		}
	}

	/// A size 4:2:0 chroma cannot halve is refused before any device opens.
	#[test]
	fn an_odd_or_empty_size_is_refused() {
		for (width, height) in [(641, 480), (640, 479), (0, 480), (640, 0)] {
			let err = Encoder::new(Config {
				width,
				height,
				..config(Codec::H264)
			})
			.err()
			.expect("refused");
			assert!(err.to_string().contains("even"), "{width}x{height}: {err:#}");
		}
	}

	/// A QP range past the codecs' coarsest quantizer, with its floor above its
	/// ceiling, or with a ceiling of 0 is refused before any device opens.
	#[test]
	fn an_invalid_qp_range_is_refused() {
		for qp in [30..=52, RangeInclusive::new(34, 30), 0..=0] {
			let err = Encoder::new(Config {
				qp: Some(qp.clone()),
				..config(Codec::H264)
			})
			.err()
			.expect("refused");
			assert!(err.to_string().contains("QP range"), "{qp:?}: {err:#}");
		}
	}

	/// Encodes `frames` NV12 pictures from `picture`, returning each access unit's size.
	fn coded_sizes(config: Config, frames: u32, picture: impl Fn(u32) -> Vec<u8>) -> Vec<usize> {
		let mut encoder = encoder(config);
		(0..frames)
			.map(|step| encoder.encode_nv12(&picture(step), false).expect("encode").data.len())
			.collect()
	}

	/// A still, detailed picture's periodic IDR is held to the HRD, a few frames
	/// of the bitrate, which codes it coarsely. A ceiling keeps it sharp by
	/// spending past the bitrate instead.
	#[test]
	#[ignore = "requires a VA-API render node"]
	fn a_qp_ceiling_keeps_a_still_keyframe_sharp() {
		const SIZE: (u32, u32) = (640, 360);
		// Dark strokes on white, laid out like lines of text.
		let (w, h) = (SIZE.0 as usize, SIZE.1 as usize);
		let mut text = vec![128u8; w * h + w * h / 2];
		for y in 0..h {
			for x in 0..w {
				let stroke = y % 14 < 10 && x % 8 < 6 && (x / 8 * 31 + y / 14 * 17 + x % 8 * 3 + y % 14 * 5) % 7 < 3;
				text[y * w + x] = if stroke { 40 } else { 235 };
			}
		}
		for codec in CODECS {
			// The second IDR, at frame 30, is the first the rate controller holds:
			// the first opens an empty buffer.
			let second_idr = |qp: RangeInclusive<u8>| {
				let config = Config {
					codec,
					qp: Some(qp),
					..crate::testing::encode_config(SIZE.0, SIZE.1, 1_400_000, 30)
				};
				coded_sizes(config, 31, |_| text.clone())[30]
			};
			let held = second_idr(DEFAULT_MIN_QP..=MAX_QP);
			let sharp = second_idr(DEFAULT_MIN_QP..=34);
			eprintln!("{codec:?} second IDR: {held} bytes within QP 24-51, {sharp} within 24-34");
			assert!(
				sharp > 2 * held,
				"{codec:?}: the ceiling did not sharpen the IDR: {held} -> {sharp} bytes"
			);
		}
	}

	/// The floor still holds a calm scene under a generous bitrate when a
	/// ceiling is set too: a finer floor spends more on the same pictures.
	#[test]
	#[ignore = "requires a VA-API render node"]
	fn the_qp_floor_holds_under_a_ceiling() {
		const SIZE: (u32, u32) = (640, 360);
		// A detailed picture drifting a pixel a frame.
		let calm = |step: u32| {
			let (w, h) = (SIZE.0 as usize, SIZE.1 as usize);
			let mut frame = vec![128u8; w * h + w * h / 2];
			for y in 0..h {
				for x in 0..w {
					let sx = x + step as usize;
					frame[y * w + x] = (((sx * 7) ^ (y * 13)) & 0xff) as u8 / 2 + ((sx / 9 + y / 5) % 2) as u8 * 64;
				}
			}
			frame
		};
		for codec in CODECS {
			// The mean picture after the first second, with no IDR past the first.
			let mean = |qp: RangeInclusive<u8>| {
				let config = Config {
					codec,
					qp: Some(qp),
					..crate::testing::encode_config(SIZE.0, SIZE.1, 8_000_000, 300)
				};
				let sizes = coded_sizes(config, 90, calm);
				sizes[30..].iter().sum::<usize>() / 60
			};
			let floored = mean(36..=40);
			let unfloored = mean(10..=40);
			eprintln!("{codec:?} calm picture: {floored} bytes within QP 36-40, {unfloored} within 10-40");
			assert!(
				unfloored > floored * 3 / 2,
				"{codec:?}: a floor of 36 spent {floored} bytes a picture, a floor of 10 {unfloored}"
			);
		}
	}

	/// The write-only upload puts exactly the frame's pixels into the surface,
	/// as a `vaGetImage` read-back of it sees them.
	#[test]
	#[ignore = "requires a VA-API render node"]
	fn an_upload_reads_back_as_the_same_pixels() {
		let display = crate::testing::display();
		for (width, height) in [(WIDTH, HEIGHT), (852, 478)] {
			let frame = nv12_frame(width, height, 3);
			let mut surface = blank_surface(&display, VA_FOURCC_NV12, VA_RT_FORMAT_YUV420, (width, height));
			let format = image_format(&display, VA_FOURCC_NV12);
			let mut staging = None;
			upload_nv12(format, &mut surface, &mut staging, &frame).expect("upload");
			surface.sync().unwrap();

			let image = crate::image::Image::create_from(&surface, format, (width, height), (width, height))
				.expect("read back");
			let (va_image, data) = (*image.image(), image.as_ref());
			let (w, h) = (width as usize, height as usize);
			for (plane, rows, src) in [(0, h, &frame[..w * h]), (1, h / 2, &frame[w * h..])] {
				let (offset, pitch) = (va_image.offsets[plane] as usize, va_image.pitches[plane] as usize);
				for (row, src) in src.chunks_exact(w).take(rows).enumerate() {
					let at = offset + row * pitch;
					assert_eq!(&data[at..at + w], src, "{width}x{height} plane {plane} row {row}");
				}
			}
		}
	}

	/// An IDR opens every group, and only there, carrying the parameter sets.
	#[test]
	#[ignore = "requires a VA-API render node"]
	fn keyframes_follow_the_group_length() {
		for codec in CODECS {
			let mut encoder = encoder(Config {
				gop: NonZeroU32::new(10).unwrap(),
				..config(codec)
			});
			let (idr_type, parameter_sets) = idr_types(codec);
			for step in 0..25 {
				let unit = encoder
					.encode_nv12(&nv12_frame(WIDTH, HEIGHT, step), false)
					.expect("encode");
				let types = nal_types(codec, &unit.data);
				let idr = types.contains(&idr_type);
				assert_eq!(unit.keyframe, idr, "{codec:?} frame {step} has NAL types {types:?}");
				assert_eq!(idr, step % 10 == 0, "{codec:?} frame {step} has NAL types {types:?}");
				if idr {
					assert!(
						parameter_sets.iter().all(|kind| types.contains(kind)),
						"a {codec:?} IDR carries its parameter sets: {types:?}"
					);
				}
			}
			// A forced keyframe restarts the count: the next IDR is a group later.
			for step in 0..=10 {
				let unit = encoder
					.encode_nv12(&nv12_frame(WIDTH, HEIGHT, step), step == 0)
					.expect("encode");
				assert_eq!(
					(unit.keyframe, nal_types(codec, &unit.data).contains(&idr_type)),
					(step % 10 == 0, step % 10 == 0),
					"{codec:?} frame {step} after the forced keyframe"
				);
			}
		}
	}

	/// A buffer the driver refuses leaves the encoder usable, so the caller's
	/// CPU fallback can encode the same frame.
	#[test]
	#[ignore = "requires a VA-API render node and FFmpeg"]
	fn a_refused_import_leaves_the_encoder_usable() {
		let mut encoder = encoder(config(Codec::H264));
		let display = crate::testing::display();
		// A format with no mapping, and a real buffer under a modifier no driver has.
		let unmapped = DmaBuf {
			drm_format: u32::from_le_bytes(*b"ZZZZ"),
			..nv12_dmabuf(&display, (WIDTH, HEIGHT), 0)
		};
		let refused = encoder.encode_dmabuf(unmapped, true);
		assert!(matches!(refused, Err(Error::Refused(_))), "{refused:?}");
		let unknown_modifier = DmaBuf {
			modifier: 0x00ff_ffff_ffff_fffe,
			..nv12_dmabuf(&display, (WIDTH, HEIGHT), 0)
		};
		let refused = encoder.encode_dmabuf(unknown_modifier, true);
		assert!(matches!(refused, Err(Error::Refused(_))), "{refused:?}");

		let unit = encoder
			.encode_nv12(&nv12_frame(WIDTH, HEIGHT, 0), true)
			.expect("the CPU path still encodes")
			.data;
		let decoded = ffmpeg_decode(Codec::H264, &unit);
		let psnr = luma_psnr(&nv12_frame(WIDTH, HEIGHT, 0), &decoded, WIDTH, HEIGHT);
		assert!(psnr > 35.0, "decoded at {psnr:.1} dB");
	}

	/// A buffer short of whole coding blocks is not encoded in place: the
	/// encoder reads whole blocks, so it goes through the video processor into
	/// the padded input surface. That is 1080 rows for H.264, which reads 1088,
	/// and 1076 for H.265, whose minimum coding blocks are 8 or 16 rows.
	#[test]
	#[ignore = "requires a VA-API render node and FFmpeg"]
	fn a_buffer_short_of_whole_coding_blocks_is_blitted() {
		let cases = [(Codec::H264, (1920, 1080)), (Codec::H265, (1920, 1076))];
		for (codec, (width, height)) in cases
			.into_iter()
			.chain(av1_available().then_some((Codec::Av1, (640, 480))))
		{
			let mut encoder = encoder(Config {
				width,
				height,
				bitrate: NonZeroU32::new(4_000_000).unwrap(),
				color: Color::infer(height),
				..config(codec)
			});
			let display = crate::testing::display();
			let unit = encoder
				.encode_dmabuf(nv12_dmabuf(&display, (width, height), 0), true)
				.expect("encode the DMA-BUF")
				.data;
			let decoded = ffmpeg_decode(codec, &unit);
			let frame = nv12_frame(width, height, 0);
			assert_eq!(decoded.len(), frame.len(), "{codec:?} decoded at another size");
			let psnr = luma_psnr(&frame, &decoded, width, height);
			assert!(psnr > 35.0, "{codec:?} decoded at {psnr:.1} dB");
		}
	}

	/// A YUV buffer labelled with another color space is converted into the
	/// stream's, not relabelled.
	#[test]
	#[ignore = "requires a VA-API render node and FFmpeg"]
	fn a_yuv_dmabuf_in_another_space_is_converted() {
		for codec in codecs_with_av1() {
			let mut encoder = encoder(Config {
				color: Color::BT601,
				..config(codec)
			});
			let display = crate::testing::display();
			// Flat red, written in BT.709.
			let [y, u, v] = limited([255, 0, 0], Color::BT709).map(|value| value.round() as u8);
			let surface = surface_with(
				&display,
				VA_FOURCC_NV12,
				VA_RT_FORMAT_YUV420,
				(WIDTH, HEIGHT),
				|data, image| {
					for row in 0..HEIGHT as usize {
						let at = image.offsets[0] as usize + row * image.pitches[0] as usize;
						data[at..at + WIDTH as usize].fill(y);
					}
					for row in 0..HEIGHT as usize / 2 {
						let at = image.offsets[1] as usize + row * image.pitches[1] as usize;
						for pair in data[at..at + WIDTH as usize].as_chunks_mut::<2>().0 {
							pair.copy_from_slice(&[u, v]);
						}
					}
				},
			);
			let buffer = DmaBuf {
				color: Some(Color::BT709),
				..DmaBuf::from_prime(surface.export_prime().expect("export")).expect("one object")
			};
			let unit = encoder.encode_dmabuf(buffer, true).expect("encode").data;
			let decoded = ffmpeg_decode(codec, &unit);

			let (w, h) = (WIDTH as usize, HEIGHT as usize);
			let (luma, chroma) = decoded.split_at(w * h);
			let actual = [
				mean(luma, w, (w / 4, h / 4, w * 3 / 4, h * 3 / 4), 1, 0),
				mean(chroma, w, (w / 8, h / 8, w * 3 / 8, h * 3 / 8), 2, 0),
				mean(chroma, w, (w / 8, h / 8, w * 3 / 8, h * 3 / 8), 2, 1),
			];
			let expected = limited([255, 0, 0], Color::BT601);
			for (channel, (a, e)) in actual.iter().zip(expected).enumerate() {
				assert!(
					(a - e).abs() < 6.0,
					"{codec:?} channel {channel}: decoded {a:.1}, expected BT.601 {e:.1}"
				);
			}
		}
	}

	/// An NV12 DMA-BUF at the encoder's size is encoded from the producer's memory.
	#[test]
	#[ignore = "requires a VA-API render node and FFmpeg"]
	fn an_nv12_dmabuf_encodes_in_place() {
		for codec in codecs_with_av1() {
			let height = if codec == Codec::Av1 {
				HEIGHT.next_multiple_of(64)
			} else {
				HEIGHT
			};
			let mut encoder = encoder(Config {
				height,
				..config(codec)
			});
			let display = crate::testing::display();
			let mut stream = Vec::new();
			for step in 0..5 {
				let buffer = nv12_dmabuf(&display, (WIDTH, height), step);
				stream.extend(encoder.encode_dmabuf(buffer, false).expect("encode the DMA-BUF").data);
			}
			assert!(encoder.processor.is_none(), "in-place input bypasses VPP");
			let decoded = ffmpeg_decode(codec, &stream);
			let len = nv12_frame(WIDTH, height, 0).len();
			assert_eq!(decoded.len(), 5 * len, "{codec:?}");
			for step in 0..5 {
				let psnr = luma_psnr(
					&nv12_frame(WIDTH, height, step),
					&decoded[step as usize * len..],
					WIDTH,
					height,
				);
				assert!(psnr > 35.0, "{codec:?} picture {step} decoded at {psnr:.1} dB");
			}
		}
	}

	/// An NV12 DMA-BUF at another size is scaled to the encoder's on the GPU.
	#[test]
	#[ignore = "requires a VA-API render node and FFmpeg"]
	fn a_dmabuf_at_another_size_is_scaled() {
		for codec in codecs_with_av1() {
			let mut encoder = encoder(config(codec));
			let display = crate::testing::display();
			let mut stream = Vec::new();
			for step in 0..3 {
				let buffer = nv12_dmabuf(&display, (WIDTH * 2, HEIGHT * 2), step);
				stream.extend(encoder.encode_dmabuf(buffer, false).expect("encode the DMA-BUF").data);
			}
			let decoded = ffmpeg_decode(codec, &stream);
			let len = nv12_frame(WIDTH, HEIGHT, 0).len();
			assert_eq!(decoded.len(), 3 * len, "{codec:?}: the output is at the encoder's size");
			// Compare against the source scaled on the CPU by point sampling, which
			// differs from the GPU filter only at edges. 25 dB separates a scale
			// from a crop, which scores about 16 dB on this gradient.
			for step in 0..3u32 {
				let source = nv12_frame(WIDTH * 2, HEIGHT * 2, step);
				let mut expected = vec![0u8; (WIDTH * HEIGHT) as usize];
				for y in 0..HEIGHT as usize {
					for x in 0..WIDTH as usize {
						expected[y * WIDTH as usize + x] = source[(y * 2) * (WIDTH as usize * 2) + x * 2];
					}
				}
				let psnr = luma_psnr(&expected, &decoded[step as usize * len..], WIDTH, HEIGHT);
				assert!(psnr > 25.0, "{codec:?} picture {step} decoded at {psnr:.1} dB");
			}
		}
	}

	/// A packed RGB DMA-BUF is converted on the GPU into the configured color space.
	#[test]
	#[ignore = "requires a VA-API render node and FFmpeg"]
	fn an_rgb_dmabuf_is_converted_to_the_configured_space() {
		// Four flat quadrants, so the check reads colors rather than edges.
		const QUADRANTS: [[u8; 3]; 4] = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]];
		for (codec, color) in codecs_with_av1().flat_map(|codec| [(codec, Color::BT601), (codec, Color::BT709)]) {
			let mut encoder = encoder(Config { color, ..config(codec) });
			let display = crate::testing::display();
			let surface = surface_with(
				&display,
				VA_FOURCC_BGRX,
				VA_RT_FORMAT_RGB32,
				(WIDTH, HEIGHT),
				|data, image| {
					let pitch = image.pitches[0] as usize;
					let offset = image.offsets[0] as usize;
					for y in 0..HEIGHT as usize {
						for x in 0..WIDTH as usize {
							let quadrant = (y >= HEIGHT as usize / 2) as usize * 2 + (x >= WIDTH as usize / 2) as usize;
							let [r, g, b] = QUADRANTS[quadrant];
							let at = offset + y * pitch + x * 4;
							data[at..at + 4].copy_from_slice(&[b, g, r, 255]);
						}
					}
				},
			);
			let exported = surface.export_prime().expect("export");
			let buffer = DmaBuf::from_prime(exported).expect("one object");
			assert_eq!(buffer.drm_format, crate::dmabuf::drm::XRGB8888);
			let unit = encoder
				.encode_dmabuf(buffer, false)
				.expect("encode the RGB DMA-BUF")
				.data;
			let decoded = ffmpeg_decode(codec, &unit);

			let (w, h) = (WIDTH as usize, HEIGHT as usize);
			let (luma, chroma) = decoded.split_at(w * h);
			for (quadrant, rgb) in QUADRANTS.iter().enumerate() {
				let (qx, qy) = (quadrant % 2, quadrant / 2);
				// The middle half of each quadrant, clear of the chroma bleed at its edges.
				let area = |scale: usize| {
					let (qw, qh) = (w / 2 / scale, h / 2 / scale);
					(
						qx * qw + qw / 4,
						qy * qh + qh / 4,
						qx * qw + qw * 3 / 4,
						qy * qh + qh * 3 / 4,
					)
				};
				let actual = [
					mean(luma, w, area(1), 1, 0),
					mean(chroma, w, area(2), 2, 0),
					mean(chroma, w, area(2), 2, 1),
				];
				let expected = limited(*rgb, color);
				for (channel, (a, e)) in actual.iter().zip(expected).enumerate() {
					assert!(
						(a - e).abs() < 6.0,
						"{codec:?} {color:?} quadrant {quadrant} channel {channel}: decoded {a:.1}, expected {e:.1}"
					);
				}
			}
		}
	}

	#[test]
	fn the_level_covers_the_frame_size_and_rate() {
		assert_eq!(level(320, 240, 30), Some(Level::L4));
		assert_eq!(level(1920, 1080, 30), Some(Level::L4));
		assert_eq!(level(1920, 1080, 60), Some(Level::L4_2));
		assert_eq!(level(2560, 1440, 30), Some(Level::L5));
		assert_eq!(level(3840, 2160, 30), Some(Level::L5_1));
		assert_eq!(level(3840, 2160, 60), Some(Level::L5_2));
		// 4080 macroblocks fit level 4's MaxFS, but 272 macroblocks across do not.
		assert_eq!(level(4352, 240, 30), Some(Level::L5));
		// Past Level 6.2 fails rather than silently clamping.
		assert_eq!(level(16_384, 16_384, 30), None);
	}

	#[test]
	fn an_unknown_framerate_still_builds_the_parameter_sets() {
		build_sps_pps(&Config {
			framerate: 0,
			..config(Codec::H264)
		})
		.expect("build the SPS and PPS for framerate 0");
	}

	/// Refused before a device opens: 16 bits hold it, and past 2^31 its field rate wrapped.
	#[test]
	fn a_framerate_past_16_bits_is_refused() {
		for framerate in [1 << 16, 1 << 31, u32::MAX] {
			let refused = Encoder::new(Config {
				framerate,
				..config(Codec::H264)
			});
			let error = refused.err().expect("a framerate VA-API cannot carry");
			assert!(error.to_string().contains("framerate"), "{error:#}");
		}
		build_sps_pps(&Config {
			width: 128,
			height: 128,
			framerate: u32::from(u16::MAX),
			..config(Codec::H264)
		})
		.expect("the highest framerate accepted fits the SPS at a level-valid size");
		// 640x480 at 65,535 fps is ~78.6M MB/s, well past Level 6.2's 16.7M MB/s.
		assert!(build_sps_pps(&Config {
			framerate: u32::from(u16::MAX),
			..config(Codec::H264)
		})
		.is_err());
	}

	/// Returns the limited-range Y'CbCr of an RGB color, per BT.601 or BT.709.
	fn limited([r, g, b]: [u8; 3], color: Color) -> [f64; 3] {
		let (kr, kb) = match color.matrix {
			crate::Matrix::Bt601 => (0.299, 0.114),
			crate::Matrix::Bt709 => (0.2126, 0.0722),
		};
		let (r, g, b) = (r as f64, g as f64, b as f64);
		let y = kr * r + (1.0 - kr - kb) * g + kb * b;
		[
			16.0 + y * 219.0 / 255.0,
			128.0 + (b - y) / (2.0 * (1.0 - kb)) * 224.0 / 255.0,
			128.0 + (r - y) / (2.0 * (1.0 - kr)) * 224.0 / 255.0,
		]
	}

	/// Lowering the bitrate mid-stream shrinks the pictures without an IDR, and
	/// the rate controller holds the stream near each target.
	#[test]
	#[ignore = "requires a VA-API render node"]
	fn a_bitrate_change_takes_effect_without_a_keyframe() {
		for codec in codecs_with_av1() {
			let mut encoder = encoder(Config {
				gop: NonZeroU32::new(1_000).unwrap(),
				..config(codec)
			});

			// A zone plate whose phase moves every picture: detail motion
			// compensation cannot predict, so 2 Mbps is spent, yet the drivers
			// can code it at 250 kbps when the quantizer may go high enough.
			let frame = |step: u32| {
				let (w, h) = (WIDTH as usize, HEIGHT as usize);
				let mut frame = vec![128u8; w * h + w * h.div_ceil(2)];
				for y in 0..h {
					for x in 0..w {
						let (dx, dy) = (x as f64 - w as f64 / 2.0, y as f64 - h as f64 / 2.0);
						let phase = (dx * dx + dy * dy) * 0.002 + f64::from(step) * 0.5;
						frame[y * w + x] = (128.0 + 100.0 * phase.cos()) as u8;
					}
				}
				frame
			};
			// The mean picture size over the second half of 60 frames, once the
			// rate controller has settled.
			// Also asserts that no picture after the first is an IDR.
			let average = |encoder: &mut Encoder, from: u32| {
				let sizes: Vec<usize> = (from..from + 60)
					.map(|step| {
						let unit = encoder.encode_nv12(&frame(step), false).expect("encode");
						assert_eq!(unit.keyframe, step == 0, "{codec:?} picture {step}");
						let unit = unit.data;
						if step > 0 {
							assert!(
								match codec {
									Codec::Av1 => unit.starts_with(&[0x12, 0, 0x1a]),
									_ => !nal_types(codec, &unit).contains(&idr_types(codec).0),
								},
								"{codec:?} picture {step} is an IDR"
							);
						}
						unit.len()
					})
					.collect();
				sizes[30..].iter().sum::<usize>() / 30
			};

			// A settled stream within a quarter above its target; a quantizer
			// ceiling the rate controller cannot get past misses by double or more.
			let within = |bytes: usize, bitrate: u32| {
				let target = bitrate as usize / 8 / 30;
				assert!(
					bytes * 4 <= target * 5,
					"{codec:?} at {bitrate} bps: {bytes} bytes per picture, the target is {target}"
				);
			};

			let high = average(&mut encoder, 0);
			within(high, 2_000_000);
			encoder.set_bitrate(NonZeroU32::new(250_000).unwrap());
			assert_eq!(encoder.config().bitrate.get(), 250_000);
			let low = average(&mut encoder, 60);
			eprintln!("{codec:?} mean picture at 2 Mbps: {high} bytes, at 250 kbps: {low} bytes");
			within(low, 250_000);
			if codec == Codec::Av1 {
				// Level 3.0 covers up to 6 Mbps. The next frame is still an
				// inter picture when the caller goes beyond that limit.
				encoder.set_bitrate(NonZeroU32::new(6_000_001).unwrap());
				assert_eq!(encoder.config().bitrate.get(), 6_000_001);
				let raised = average(&mut encoder, 120);
				assert!(raised > high, "rate did not rise: {high} -> {raised}");
				within(raised, 6_000_001);
			}
			assert!(
				low * 3 < high,
				"{codec:?}: the rate did not drop: {high} -> {low} bytes per picture"
			);
		}
	}

	pub(super) fn codecs_with_av1() -> impl Iterator<Item = Codec> {
		CODECS.into_iter().chain(av1_available().then_some(Codec::Av1))
	}

	/// A driver with no AV1 encode entrypoint must refuse it at both public entry points.
	fn av1_available() -> bool {
		let display = crate::testing::display();
		if display
			.query_config_entrypoints(VAProfile::VAProfileAV1Profile0)
			.is_ok_and(|entries| {
				entries.iter().any(|&v| {
					matches!(
						v,
						VAEntrypoint::VAEntrypointEncSlice | VAEntrypoint::VAEntrypointEncSliceLP
					)
				})
			}) {
			probe(&display, Codec::Av1).expect("AV1 encode profile");
			return true;
		}
		assert!(probe(&display, Codec::Av1).is_err());
		assert!(Encoder::new(Config {
			device: Some(crate::testing::device()),
			..config(Codec::Av1)
		})
		.is_err());
		false
	}

	#[test]
	#[ignore = "requires a VA-API render node and FFmpeg"]
	fn av1_portrait_respects_driver_limits() {
		if !av1_available() {
			return;
		}
		let limits = probe(&crate::testing::display(), Codec::Av1).unwrap();
		let (x, y) = limits.visible_alignment();
		for (w, h) in [(1440u32, 2560u32), (2160, 3840)] {
			let (width, height) = (w.next_multiple_of(x), h.next_multiple_of(y));
			let config = Config {
				width,
				height,
				bitrate: NonZeroU32::new(20_000_000).unwrap(),
				device: Some(crate::testing::device()),
				..config(Codec::Av1)
			};
			if limits.check(width, height).is_err() {
				assert!(Encoder::new(config).is_err(), "driver size limits must hold");
				continue;
			}
			let mut encoder = encoder(config);
			let frame = nv12_frame(width, height, 0);
			let unit = encoder.encode_nv12(&frame, false).expect("encode AV1 portrait").data;
			let decoded = ffmpeg_decode(Codec::Av1, &unit);
			assert_eq!(decoded.len(), frame.len());
			let psnr = luma_psnr(&frame, &decoded, width, height);
			eprintln!("AV1 {width}x{height}: {psnr:.1} dB");
			assert!(psnr > 35., "portrait frame decoded at {psnr} dB");
		}
	}

	#[test]
	#[ignore = "requires a VA-API render node and FFmpeg"]
	fn av1_late_joiner() {
		if !av1_available() {
			return;
		}
		for (width, height, bitrate, level) in [(640, 512, 12_000_000, "8"), (640, 480, 2_000_000, "4")] {
			let mut encoder = encoder(Config {
				width,
				height,
				bitrate: NonZeroU32::new(bitrate).unwrap(),
				gop: NonZeroU32::new(4).unwrap(),
				..config(Codec::Av1)
			});
			let mut stream = Vec::new();
			for step in 0..8 {
				if step == 2 && bitrate == 2_000_000 {
					// The next sequence header must retain the original level,
					// even after crossing its bitrate limit.
					encoder.set_bitrate(NonZeroU32::new(6_000_001).unwrap());
				}
				let frame = nv12_frame(width, height, step);
				let unit = encoder.encode_nv12(&frame, false).expect("encode AV1");
				assert_eq!(unit.keyframe, step % 4 == 0, "frame {step}");
				let unit = unit.data;
				assert_eq!(&unit[..2], &[0x12, 0], "temporal delimiter");
				assert_eq!(unit[2] >> 3, if step % 4 == 0 { 1 } else { 3 }, "OBU after delimiter");
				if step == 4 {
					stream.clear();
				}
				stream.extend(unit);
			}
			assert_eq!(ffprobe(Codec::Av1, &stream, "stream=level").unwrap(), level);
			let decoded = ffmpeg_decode(Codec::Av1, &stream);
			let size = (width * height * 3 / 2) as usize;
			assert_eq!(decoded.len(), 4 * size);
			for (step, actual) in decoded.chunks_exact(size).enumerate() {
				let expected = nv12_frame(width, height, step as u32 + 4);
				let psnr = luma_psnr(&expected, actual, width, height);
				assert!(psnr > 35., "frame {step} decoded at {psnr} dB");
			}
		}
	}
}
