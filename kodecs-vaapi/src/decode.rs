// Copyright 2022 The ChromiumOS Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.
//
// Adapted from discord/cros-codecs (`decoder/stateless/h264.rs` and
// `decoder/stateless/h264/vaapi.rs`), itself BSD-3-Clause / Copyright The
// ChromiumOS Authors. See LICENSE.cros-codecs.

//! Thin VA-API H.264 and H.265 decoder built on the vendored libva binding.
//!
//! The mirror of [`crate::encode`]. It parses H.264 parameter sets and slices
//! with kodecs-h264 and H.265 parameter sets and slices with kodecs-h265, and
//! marks references and orders output with [`kodecs_h264::dpb`] and, for H.265,
//! `codec::h265` from discord/cros-codecs (BSD-3-Clause), then drives libva directly rather than vendoring cros-codecs's generic
//! multi-backend decoder framework. The per-picture and per-slice VA buffer
//! population is ported from cros-codecs's `decoder/stateless/h264/vaapi.rs`
//! and, in `h265.rs`, from `decoder/stateless/h265.rs` and
//! `decoder/stateless/h265/vaapi.rs`.
//!
//! Feed [`Decoder::submit`] one Annex-B access unit at a time. The GPU can
//! work ahead until [`Decoder::receive`] or [`Decoder::receive_exported`]
//! needs the pixels. Drain available pictures after [`Decoder::flush`] as well.
//!
//! Output trails input by the reorder depth the SPS declares. H.264 bumps
//! the DPB when a new picture needs a frame buffer (C.4.5.3), and also lets a
//! picture out as soon as more pictures wait than the SPS's reorder limit
//! allows, so a stream that declares no reordering comes out as it decodes
//! rather than one picture behind. An SPS without `bitstream_restriction`
//! declares nothing, so E.2.1 infers the DPB size and such a stream still
//! trails by it, unless its profile is an intra one, which reorders nothing. H.265 bumps by the SPS's reorder limit (C.5.2) to the same
//! effect. A stream with B-frames still holds pictures back, so [`Frame`]
//! carries the timestamp of the access unit it was coded in, and
//! [`Decoder::flush`] is what releases the tail at the end of a stream.
//!
//! Progressive 8-bit 4:2:0 only: a sequence that is interlaced, deeper than 8
//! bits, or not 4:2:0 is rejected rather than decoded wrongly. This covers
//! the H.264 and H.265 streams this crate encodes. AV1 is encode-only.
//! H.265 is the Main profile, with Main 10 and Main Still Picture streams that
//! hold 8-bit samples decoded the same way. Left and top cropping are rejected;
//! right and bottom cropping are supported.

use std::cell::Cell;
use std::num::NonZeroUsize;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, bail, Context as _};

use crate::codec::Codec;
use crate::pool::{PooledSurface, SurfacePool};
use crate::{
	bindings, image::Image, Config as VaConfig, Context, Display, DrmPrimeSurfaceDescriptor,
	DrmPrimeSurfaceDescriptorLayer, Picture, Surface, UsageHint, VAConfigAttrib, VAConfigAttribType, VAEntrypoint,
	VAProfile, VaError, VA_FOURCC_NV12, VA_INVALID_ID, VA_PICTURE_H264_INVALID, VA_PICTURE_H264_LONG_TERM_REFERENCE,
	VA_PICTURE_H264_SHORT_TERM_REFERENCE, VA_RT_FORMAT_YUV420, VA_SLICE_DATA_FLAG_ALL,
};
use kodecs_h264::dpb::{self, Dpb, Late, Mark};
use kodecs_h264::{
	split_annex_b, Level, Limits, Marking, Matrix, Mmco, Nalu, NaluHeader, NaluType, Parser, PicOrderCnt, PictureId,
	PocTracker, PocUpdate, Pps, Profile, SliceHeader, SliceType, Sps, Unit,
};

mod h265;

/// Decoder configuration. The optional limits further restrict codec and device limits.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Config {
	/// Maximum coded dimensions, including any padding outside the visible crop.
	pub max_size: Option<(u32, u32)>,
	/// Maximum SPS level_idc (H.264) or general_level_idc (H.265), in bitstream units.
	/// For H.264 this bounds the effective level after understated-level promotion.
	/// For instance, 51 and 153 respectively denote level 5.1.
	pub max_level: Option<u8>,
	/// Stop admitting input once this many pictures await receipt (1 by default, at most 8).
	/// A single submission can also release the codec's bounded reorder window.
	pub queue_depth: NonZeroUsize,
	/// The format to decode, H.264 unless set.
	pub codec: Codec,
	/// DRM render node to open (e.g. `/dev/dri/renderD128`).
	///
	/// `None`, the default, opens the first node whose driver can decode
	/// [`codec`](Self::codec).
	pub device: Option<PathBuf>,
}

impl Config {
	/// Returns an H.264 configuration that opens the first render node whose driver can decode it.
	pub fn new() -> Self {
		Self {
			codec: Codec::H264,
			device: None,
			max_size: None,
			max_level: None,
			queue_depth: NonZeroUsize::MIN,
		}
	}
}

struct Bounds {
	size: Option<(u32, u32)>,
	level: Option<u8>,
	depth: NonZeroUsize,
}

impl Default for Bounds {
	fn default() -> Self {
		Self {
			size: None,
			level: None,
			depth: NonZeroUsize::MIN,
		}
	}
}

impl Bounds {
	fn check(&self, coded: (u32, u32), level: u8) -> anyhow::Result<()> {
		if let Some((w, h)) = self.size {
			if coded.0 > w || coded.1 > h {
				return Err(anyhow!(DecodeErrorKind::Limit)
					.context(format!("coded picture {}x{} exceeds {w}x{h}", coded.0, coded.1)));
			}
		}
		if let Some(max) = self.level {
			if level > max {
				return Err(anyhow!(DecodeErrorKind::Limit).context(format!("level_idc {level} exceeds {max}")));
			}
		}
		Ok(())
	}

	fn check_h264(&self, coded: (u32, u32), level: Level) -> anyhow::Result<()> {
		if let Some((w, h)) = self.size {
			if coded.0 > w || coded.1 > h {
				return Err(anyhow!(DecodeErrorKind::Limit)
					.context(format!("coded picture {}x{} exceeds {w}x{h}", coded.0, coded.1)));
			}
		}
		if let Some(max) = self.level {
			let max = Level::new(max);
			if h264_level_order(level) > h264_level_order(max) {
				return Err(anyhow!(DecodeErrorKind::Limit).context(format!(
					"level_idc {} exceeds {}",
					level.value(),
					max.value()
				)));
			}
		}
		Ok(())
	}
}

/// H.264 level 1b is ordered between levels 1 and 1.1 (Table A-1).
fn h264_level_order(level: Level) -> u16 {
	match Level::new(level.value()) {
		Level::L1B => 21,
		level => 2 * u16::from(level.value()),
	}
}

impl Default for Config {
	fn default() -> Self {
		Self::new()
	}
}

/// Metadata for the tightly packed NV12 picture written by [`Decoder::receive`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Decoded {
	/// Timestamp supplied with the access unit, preserved across reordering.
	pub timestamp: u64,
	/// Visible width after cropping.
	pub width: u32,
	/// Visible height after cropping.
	pub height: u32,
}

/// One decoded picture, downloaded to client memory as tightly packed NV12.
#[derive(Clone)]
pub struct Frame {
	/// Timestamp of the access unit this picture was coded in, as handed to
	/// [`Decoder::submit`].
	pub timestamp: u64,
	/// Visible width in pixels, i.e. after the SPS cropping rectangle.
	pub width: u32,
	/// Visible height in pixels.
	pub height: u32,
	/// NV12 planes with no row padding: `width * height` luma bytes followed by
	/// `width * height / 2` interleaved chroma bytes.
	pub data: Vec<u8>,
}

/// One decoded picture, left in the surface the hardware wrote it into.
///
/// The GPU counterpart of [`Frame`]: same picture, same timestamp, but a DRM
/// PRIME export of the surface rather than a copy of its pixels. The frame owns
/// the exported file descriptors and the surface, so both the allocation and
/// libva's handle on it outlive the decoder.
///
/// The export is NV12 in one object holding both planes, which is what the
/// Intel and AMD drivers produce. Read the modifier off [`objects`](Self::objects) before
/// assuming anything about the layout: a decode target is tiled, and the plane
/// pitches carry padding the visible size does not imply. That is also why
/// [`ExportedFrame::download`] goes back through the surface instead of reading
/// the file descriptor as rows.
///
/// Dropping the frame hands its surface back to the decoder, which decodes a
/// later picture into it. The frame therefore only lends its descriptors, and a
/// consumer that clones or imports one keeps the frame for as long as anything
/// reads it: a GPU consumer holds it until the work that
/// samples it has finished, not merely until that work is submitted. A frame
/// that outlives its decoder, or the sequence it was decoded in, releases its
/// surface to the driver instead.
///
/// A lent descriptor cannot outlive the frame:
///
/// ```compile_fail,E0505
/// fn outlive(frame: kodecs_vaapi::decode::ExportedFrame) {
///     let object = frame.objects().next().unwrap();
///     drop(frame);
///     println!("{:?}", object.fd);
/// }
/// ```
///
/// This is [`Send`] and [`Sync`] even though [`Decoder`] is neither. None of
/// the decoder's `Rc`s come along. A per-surface lock serializes concurrent
/// downloads through image derivation, mapping, unmapping, and destruction.
pub struct ExportedFrame {
	/// Timestamp of the access unit this picture was coded in, as handed to
	/// [`Decoder::submit`].
	pub timestamp: u64,
	/// Visible width in pixels, i.e. after the SPS cropping rectangle.
	pub width: u32,
	/// Visible height in pixels.
	pub height: u32,
	/// The surface's export. Private, so its descriptors never leave without
	/// `surface`, which is what keeps the decoder off the memory they name.
	pub(crate) descriptor: DrmPrimeSurfaceDescriptor,
	/// The surface the picture was decoded into, held here so the decoder does
	/// not decode into it again until this drops, and so
	/// [`ExportedFrame::download`] has something to map.
	surface: Arc<PooledSurface>,
	staging: Arc<Mutex<Readback>>,
}

/// One DMA-BUF of an [`ExportedFrame`], lent for as long as the frame is borrowed.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct ExportedObject<'a> {
	/// The buffer, which the frame keeps open and out of the decoder's reach.
	pub fd: BorrowedFd<'a>,
	/// Buffer size in bytes.
	pub size: u32,
	/// DRM modifier describing the memory layout, such as tiling or compression.
	pub modifier: u64,
}

impl ExportedObject<'_> {
	/// Duplicates the descriptor, for an API that takes ownership of one, such as a Vulkan import.
	///
	/// The duplicate does not hold the surface: once the [`ExportedFrame`] drops,
	/// the decoder writes a later picture into the memory it names. Keep the
	/// frame until nothing reads the duplicate or what was imported from it.
	pub fn try_clone_fd(&self) -> std::io::Result<OwnedFd> {
		self.fd.try_clone_to_owned()
	}
}

/// Why a decoded picture could not be handed out as a DRM PRIME descriptor.
///
/// A failed export leaves the picture queued for CPU download.
#[derive(Debug, thiserror::Error)]
pub enum ExportError {
	/// `vaExportSurfaceHandle` failed, typically a driver that does not export.
	#[error("export the surface: {0}")]
	ExportPrime(#[source] VaError),
	/// The driver exported a format other than NV12.
	#[error("exported fourcc {0:#010x}, expected NV12")]
	UnexpectedFourcc(u32),
}

/// A failure category callers can act on without parsing a driver or codec message.
#[derive(Debug, Clone, Copy, thiserror::Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum DecodeErrorKind {
	/// Stream feature or profile the decoder cannot handle.
	#[error("unsupported stream")]
	Unsupported,
	/// Invalid syntax or inconsistent picture state.
	#[error("malformed access unit")]
	Malformed,
	/// A parameter set or reference picture is unavailable.
	#[error("missing reference")]
	MissingReference,
	/// The stream exceeds a codec, driver, or configured limit.
	#[error("decoder limit exceeded")]
	Limit,
	/// Receive pending output before retrying this access unit.
	/// The decoder is unchanged; do not request a keyframe.
	#[error("decoder output queue full")]
	QueueFull,
	/// A VA call failed. The original status is available here and in the cause chain.
	#[error("VA driver failure: {0}")]
	Driver(#[source] VaError),
	/// A picture could not be exported or its surface layout could not be read.
	#[error("surface unavailable")]
	Surface,
}

/// A failed submission or output operation. Other pictures remain queued in display order.
#[derive(Debug)]
#[non_exhaustive]
pub struct DecodeError {
	/// The actionable category.
	pub kind: DecodeErrorKind,
	cause: Box<dyn std::error::Error + Send + Sync>,
}

impl DecodeError {
	fn new(kind: DecodeErrorKind, cause: anyhow::Error) -> Self {
		Self {
			kind,
			cause: cause.into_boxed_dyn_error(),
		}
	}

	fn stream(error: anyhow::Error) -> Self {
		use kodecs_h264::Error as Avc;
		use kodecs_h265::ParseError as Hevc;
		use DecodeErrorKind::*;
		let kind = if let Some(kind) = error.downcast_ref::<DecodeErrorKind>() {
			*kind
		} else if let Some(status) = error.downcast_ref::<VaError>() {
			match status.va_status() as u32 {
				bindings::VA_STATUS_ERROR_UNSUPPORTED_PROFILE => Unsupported,
				bindings::VA_STATUS_ERROR_RESOLUTION_NOT_SUPPORTED => Limit,
				_ => Driver(*status),
			}
		} else if let Some(error) = error.downcast_ref::<Avc>() {
			match error {
				Avc::Unsupported => Unsupported,
				Avc::Missing | Avc::Reference => MissingReference,
				Avc::Level | Avc::Budget | Avc::MaxLevel => Limit,
				_ => Malformed,
			}
		} else if let Some(error) = error.downcast_ref::<Hevc>() {
			match error {
				Hevc::Unsupported(_) => Unsupported,
				Hevc::MissingPps(_) | Hevc::MissingSps(_) => MissingReference,
				Hevc::Level | Hevc::Budget => Limit,
				_ => Malformed,
			}
		} else {
			Malformed
		};
		Self::new(kind, error)
	}

	fn output(error: anyhow::Error) -> Self {
		let kind = error
			.downcast_ref::<VaError>()
			.map_or(DecodeErrorKind::Surface, |status| DecodeErrorKind::Driver(*status));
		Self::new(kind, error)
	}
}

impl std::fmt::Display for DecodeError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str("decode the stream")?;
		if f.alternate() {
			let mut cause: Option<&dyn std::error::Error> = Some(self.cause.as_ref());
			while let Some(error) = cause {
				write!(f, ": {error}")?;
				cause = error.source();
			}
		}
		Ok(())
	}
}

impl std::error::Error for DecodeError {
	fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
		Some(self.cause.as_ref())
	}
}

impl ExportedFrame {
	/// Exports `surface`, an NV12 picture from somewhere other than the decoder, the way the decoder exports its own.
	///
	/// A picture the video processor produced, such as a scaled copy of a
	/// captured frame, then reaches its consumer with the same descriptor and
	/// the same [`download`](Self::download) fallback as a decoded one, so one
	/// consumer handles both. `timestamp` is carried through untouched.
	///
	/// # Errors
	///
	/// Fails when the surface is not NV12, cannot be synced, or the driver will
	/// not export it.
	pub fn from_surface(surface: Surface<()>, timestamp: u64) -> anyhow::Result<Self> {
		let size = surface.size();
		if let Err(error) = surface.sync_checked() {
			if error.ambiguous {
				surface.retire();
				std::mem::forget(surface);
			}
			return Err(error.error.into());
		}
		Ok(Self::export(
			Arc::new(PooledSurface::unpooled(surface)),
			timestamp,
			size,
		)?)
	}

	/// Exports `surface`, whose picture is the top-left `width` by `height` of it, copying nothing.
	///
	/// The frame holds a reference to the surface, so a pool does not hand it
	/// out again while the caller holds the descriptor, and
	/// [`download`](Self::download) can still map it.
	pub(crate) fn export(
		surface: Arc<PooledSurface>,
		timestamp: u64,
		(width, height): (u32, u32),
	) -> Result<Self, ExportError> {
		Self::synced(surface, timestamp, (width, height), Default::default())
	}

	fn synced(
		surface: Arc<PooledSurface>,
		timestamp: u64,
		(width, height): (u32, u32),
		staging: Arc<Mutex<Readback>>,
	) -> Result<Self, ExportError> {
		let descriptor = surface.get().export_prime().map_err(ExportError::ExportPrime)?;
		if descriptor.fourcc != VA_FOURCC_NV12 {
			return Err(ExportError::UnexpectedFourcc(descriptor.fourcc));
		}
		Ok(Self {
			timestamp,
			width,
			height,
			descriptor,
			surface,
			staging,
		})
	}

	/// Returns the DMA-BUFs holding the picture, which [`layers`](Self::layers) index.
	pub fn objects(&self) -> impl ExactSizeIterator<Item = ExportedObject<'_>> {
		self.descriptor.objects.iter().map(|object| ExportedObject {
			fd: object.fd.as_fd(),
			size: object.size,
			modifier: object.drm_format_modifier,
		})
	}

	/// Returns the DRM images the picture is laid out as, with the offset and pitch of each plane.
	pub fn layers(&self) -> &[DrmPrimeSurfaceDescriptorLayer] {
		&self.descriptor.layers
	}

	/// Reads this picture back to client memory as tightly packed NV12.
	///
	/// The way back for a caller that took a descriptor and then found itself
	/// with a consumer that wants bytes. It costs the read [`Decoder::receive`]
	/// would have done up front, so prefer that entry point when nothing on the
	/// path draws on the GPU.
	///
	/// Same layout as [`Frame::data`], with the driver's row padding dropped.
	pub fn download(&self) -> anyhow::Result<Frame> {
		let _guard = self
			.surface
			.download_lock
			.lock()
			.map_err(|_| anyhow!("surface download lock poisoned"))?;
		let mut data = Vec::new();
		read_back(self.surface.get(), (self.width, self.height), &self.staging, &mut data)?;
		Ok(Frame {
			data,
			width: self.width,
			height: self.height,
			timestamp: self.timestamp,
		})
	}

	/// The surface this frame holds, which the decoder must not decode into while it does.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn surface_id(&self) -> bindings::VASurfaceID {
		self.surface.id()
	}
}

impl std::fmt::Debug for ExportedFrame {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("ExportedFrame")
			.field("timestamp", &self.timestamp)
			.field("width", &self.width)
			.field("height", &self.height)
			.field("fourcc", &self.descriptor.fourcc)
			.finish()
	}
}

impl std::fmt::Debug for Frame {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Frame")
			.field("timestamp", &self.timestamp)
			.field("width", &self.width)
			.field("height", &self.height)
			.field("bytes", &self.data.len())
			.finish()
	}
}

/// A VA-API H.264 or H.265 decoder. Built once, fed Annex-B access units, emits NV12.
///
/// # Examples
///
/// ```no_run
/// use kodecs_vaapi::decode::{Config, Decoder};
///
/// # fn main() -> anyhow::Result<()> {
/// # let access_units: Vec<Vec<u8>> = Vec::new();
/// let mut decoder = Decoder::new(Config::new())?;
/// let mut pixels = Vec::new();
/// for (index, access_unit) in access_units.iter().enumerate() {
///     decoder.submit(access_unit, index as u64)?;
///     while let Some(frame) = decoder.receive(&mut pixels)? {
///         // Use frame.timestamp and pixels here.
///     }
/// }
/// decoder.flush();
/// while let Some(frame) = decoder.receive(&mut pixels)? {
///     // Use the reordered tail here.
/// }
/// # Ok(())
/// # }
/// ```
pub struct Decoder {
	inner: Inner,
}

/// The decoder for each format. They share the VA plumbing: [`Sequence`],
/// [`Handle`], and the read-back and export of a decoded picture.
enum Inner {
	H264(H264),
	H265(h265::Decoder),
}

/// The H.264 decoder.
struct H264 {
	bounds: Bounds,
	parser: Parser,
	/// SPS of the current coded sequence. The parser may already have received a replacement.
	active: Option<Arc<Sps>>,
	dpb: Dpb<Held>,
	/// H.264 8.2.1 picture-order state, committed after a picture is stored.
	poc_tracker: PocTracker,
	/// Frame number of the previous reference picture for gap detection.
	prev_ref_frame_num: u32,
	/// VA state for the active sequence, rebuilt when the SPS changes something
	/// the config, context, or surface pool depends on.
	sequence: Option<Rc<Sequence>>,
	/// Pictures bumped out of the DPB, in output order, awaiting download.
	ready: Vec<Handle>,
	/// Whether the driver is Mesa's for AMD, which [`declared_references`] works around.
	radeonsi: bool,
	health: Rc<Health>,
	/// Set when a mid-picture failure rebuilt the active context. The submit
	/// transaction must keep that replacement instead of restoring the wedged one.
	rebuilt_context: bool,
	/// Drop order: everything above borrows the display.
	display: Display,
}

impl Decoder {
	/// Opens [`Config::device`], or the first render node that decodes
	/// [`Config::codec`], and checks that the driver exposes a decode
	/// entrypoint for it.
	///
	/// The VA config, context, and surface pool are built later, from the first
	/// SPS, since their profile and size come from the stream. This still fails
	/// early enough for a caller to fall back to another decoder when libva is
	/// missing, the node cannot be opened, or the driver does not decode the
	/// codec. A named node is never swapped for another.
	pub fn new(config: Config) -> anyhow::Result<Self> {
		crate::check_depth(config.queue_depth)?;
		let codec = config.codec;
		check_codec(codec)?;
		let (device, display) = match config.device {
			Some(device) => {
				let display =
					Display::open_drm_display(&device).map_err(|e| anyhow!("open DRM display {device:?}: {e:?}"))?;
				probe(&display, codec, None)?;
				(device, display)
			}
			None => crate::display::open_first(|display| probe(display, codec, None))
				.map_err(|e| e.context(format!("find a render node that decodes {codec:?}")))?,
		};

		tracing::info!("opened VA-API {codec:?} decoder on {device:?}");
		let mut decoder = Self::from_display(display, codec)?;
		*decoder.bounds_mut() = Bounds {
			size: config.max_size,
			level: config.max_level,
			depth: config.queue_depth,
		};
		Ok(decoder)
	}

	/// Decodes `codec` on `display`, whose driver [`probe`] has passed.
	pub(crate) fn from_display(display: Display, codec: Codec) -> anyhow::Result<Self> {
		let inner = match codec {
			Codec::H264 => Inner::H264(H264::new(display)),
			Codec::H265 => Inner::H265(h265::Decoder::new(display)),
			Codec::Av1 => bail!("AV1 decoding is not supported"),
		};
		Ok(Self { inner })
	}

	fn bounds_mut(&mut self) -> &mut Bounds {
		match &mut self.inner {
			Inner::H264(decoder) => &mut decoder.bounds,
			Inner::H265(decoder) => &mut decoder.bounds,
		}
	}

	/// Whether the caller must receive output before submitting another unit.
	pub fn is_full(&self) -> bool {
		let (len, depth) = match &self.inner {
			Inner::H264(decoder) => (decoder.ready.len(), decoder.bounds.depth),
			Inner::H265(decoder) => (decoder.ready.len(), decoder.bounds.depth),
		};
		len >= depth.get()
	}

	/// Submits one Annex-B access unit, with at most one coded picture.
	///
	/// Parameter sets alone are valid. The timestamp travels with the picture through
	/// reordering. A full queue rejects the unit before parsing. On a stream error,
	/// pictures already made due remain available to either receive method.
	pub fn submit(&mut self, access_unit: &[u8], timestamp: u64) -> Result<(), DecodeError> {
		self.check_health()?;
		if self.is_full() {
			return Err(DecodeError::stream(anyhow!(DecodeErrorKind::QueueFull)));
		}
		if !access_unit.is_empty() && !access_unit.windows(3).any(|window| window == [0, 0, 1]) {
			return Err(DecodeError::stream(anyhow!(
				"access unit of {} bytes holds no Annex-B start code; length-prefixed input has to be converted first",
				access_unit.len()
			)));
		}
		let submitted = match &mut self.inner {
			Inner::H264(decoder) => decoder.submit(access_unit, timestamp),
			Inner::H265(decoder) => decoder.submit(access_unit, timestamp),
		};
		match submitted.map_err(DecodeError::stream) {
			Err(error) if matches!(error.kind, DecodeErrorKind::Driver(_)) => Err(error),
			// A picture the unit discarded can fail its sync, which no other result may hide.
			submitted => self.check_health().and(submitted),
		}
	}

	/// Waits for the next picture in display order and replaces `out` with tightly packed
	/// NV12. Returns `None` if no picture is due. A failed read loses just this picture.
	pub fn receive(&mut self, out: &mut Vec<u8>) -> Result<Option<Decoded>, DecodeError> {
		self.check_health()?;
		if self.ready().is_empty() {
			return Ok(None);
		}
		let handle = self.ready().remove(0);
		let visible = (handle.width, handle.height);
		handle
			.sync()
			.and_then(|()| read_back(handle.surface.get(), visible, &handle.sequence.staging, out))
			.with_context(|| format!("download the picture at timestamp {}", handle.timestamp))
			.map_err(DecodeError::output)?;
		Ok(Some(Decoded {
			timestamp: handle.timestamp,
			width: handle.width,
			height: handle.height,
		}))
	}

	/// Like [`Self::receive`], also returning `None` if the next picture is still rendering.
	/// A failed status query leaves the picture queued. Use [`Self::receive`] or
	/// [`Self::receive_exported`] to finish it without polling.
	pub fn try_receive(&mut self, out: &mut Vec<u8>) -> Result<Option<Decoded>, DecodeError> {
		self.check_health()?;
		let Some(handle) = self.ready().first() else {
			return Ok(None);
		};
		match handle.surface.get().ready() {
			Ok(false) => Ok(None),
			Ok(true) => self.receive(out),
			Err(error) => Err(DecodeError::output(anyhow!(error).context("query decoded surface"))),
		}
	}

	/// Waits for the next picture and exports its surface. An export failure keeps the
	/// picture queued for [`Self::receive`]. A failed sync loses the picture.
	pub fn receive_exported(&mut self) -> Result<Option<ExportedFrame>, DecodeError> {
		self.check_health()?;
		let Some(handle) = self.ready().first() else {
			return Ok(None);
		};
		if let Err(error) = handle.sync() {
			self.ready().remove(0);
			return Err(DecodeError::output(error));
		}
		let frame = ExportedFrame::synced(
			Arc::clone(&handle.surface),
			handle.timestamp,
			(handle.width, handle.height),
			Arc::clone(&handle.sequence.staging),
		)
		.map_err(|error| {
			DecodeError::new(
				DecodeErrorKind::Surface,
				anyhow!(error).context("export decoded picture"),
			)
		})?;
		self.ready().remove(0);
		Ok(Some(frame))
	}

	/// Releases the reorder tail for receipt and forgets references. Parameter sets
	/// survive. Drain with either receive method, then resume at a random access point.
	///
	/// A poisoned session has nothing to release: the receive methods report why.
	pub fn flush(&mut self) {
		if self.is_poisoned() {
			return;
		}
		match &mut self.inner {
			Inner::H264(decoder) => decoder.reset(),
			Inner::H265(decoder) => decoder.reset(),
		}
	}

	fn ready(&mut self) -> &mut Vec<Handle> {
		match &mut self.inner {
			Inner::H264(decoder) => &mut decoder.ready,
			Inner::H265(decoder) => &mut decoder.ready,
		}
	}

	fn health(&self) -> &Health {
		match &self.inner {
			Inner::H264(decoder) => &decoder.health,
			Inner::H265(decoder) => &decoder.health,
		}
	}

	fn is_poisoned(&self) -> bool {
		self.health().check().is_err()
	}

	fn check_health(&self) -> Result<(), DecodeError> {
		self.health().check().map_err(DecodeError::stream)
	}

	/// The VA state of the active sequence.
	fn sequence(&self) -> Option<&Rc<Sequence>> {
		match &self.inner {
			Inner::H264(decoder) => decoder.sequence.as_ref(),
			Inner::H265(decoder) => decoder.sequence.as_ref(),
		}
	}
}

impl Drop for Decoder {
	fn drop(&mut self) {
		// Each picture retains itself as it drops. The active context goes with them, since a
		// failed picture may have left it wedged.
		if self.health().is_ambiguous() {
			std::mem::forget(self.sequence().cloned());
		}
	}
}

impl H264 {
	fn new(display: Display) -> Self {
		Self {
			// The access unit is already in memory, so the budget only has to
			// bound what a level allows, which the parser caps it to once an SPS
			// arrives.
			bounds: Bounds::default(),
			parser: Parser::new(
				Limits::new(Profile::High, false, Level::L6_2)
					.expect("known H.264 limits")
					.max_nal_bytes,
			),
			active: None,
			dpb: Dpb::new(Late::Tolerate),
			poc_tracker: PocTracker::default(),
			prev_ref_frame_num: 0,
			sequence: None,
			ready: Vec::new(),
			radeonsi: display
				.query_vendor_string()
				.is_ok_and(|vendor| vendor.contains("radeonsi")),
			health: Rc::default(),
			rebuilt_context: false,
			display,
		}
	}

	/// Decodes one access unit into the ready queue.
	fn submit(&mut self, access_unit: &[u8], timestamp: u64) -> anyhow::Result<()> {
		let mut stream = access_unit;
		let Some(first) = self.next_slice(&mut stream)? else {
			return Ok(());
		};
		if first.header.first_mb_in_slice != 0 {
			if first.nal.type_ == NaluType::SliceIdr {
				self.abandon_idr(first.header.marking.as_ref());
			}
			bail!("H.264 picture is missing its first slice");
		}
		let sps = &first.sps;
		let new_sps = self.active.as_ref().is_none_or(|active| !Arc::ptr_eq(active, sps));
		let admitted = h264_format(sps).and_then(|format| {
			if new_sps {
				check_scope(sps)?;
				let effective = sps.effective_level().map_err(|error| anyhow!(error))?;
				self.bounds.check_h264(format.coded, effective)?;
			}
			Ok(format)
		});
		let format = match admitted {
			Ok(format) => format,
			Err(error) => {
				if first.nal.type_ == NaluType::SliceIdr {
					self.abandon_idr(first.header.marking.as_ref());
				}
				return Err(error);
			}
		};
		let start = self
			.active
			.as_ref()
			.is_none_or(|_| self.sequence.as_ref().is_none_or(|sequence| sequence.format != format));

		if first.nal.type_ == NaluType::SliceIdr {
			// Once the IDR clears the DPB, even a driver error must leave the old
			// references unreachable. A failed VA setup has not crossed that boundary.
			self.apply_sps(sps)?;
			self.active = Some(Arc::clone(sps));
			if let Err(error) = self.decode_picture(&first, stream, timestamp) {
				self.active = None;
				return Err(error);
			}
			return Ok(());
		}

		if start && first.header.slice_type != SliceType::I {
			let reason = match first.header.slice_type {
				SliceType::P => "P slice has no real reference picture",
				SliceType::B => "B slice has no real reference picture",
				_ => "inter picture cannot join without a reference",
			};
			return Err(anyhow!(DecodeErrorKind::MissingReference).context(reason));
		}

		// A completed gap stands on its own, even if it evicted the last real
		// reference and the very next slice has to be refused. Apply the SPS in
		// that transaction first, so a replacement SPS's DPB limits govern every
		// inferred picture. Keep the coded picture in a second transaction so a
		// refusal for missing real references does not discard the completed gap.
		let frame_num = first.header.frame_num;
		let has_gap = !start
			&& frame_num != (self.prev_ref_frame_num + 1) % max_frame_num(sps)
			&& (frame_num != self.prev_ref_frame_num || self.dpb.frames().any(|frame| frame.mark != Mark::Unused));
		if has_gap {
			self.try_update(|decoder| {
				decoder.apply_sps(sps)?;
				decoder.handle_frame_num_gap(sps, frame_num)
			})?;
		}

		self.try_update(|decoder| {
			if !has_gap {
				decoder.apply_sps(sps)?;
			}
			if start {
				decoder.restart();
				decoder.active = Some(Arc::clone(sps));
				// An MMCO 4 before a non-IDR join may have allowed any index the SPS admits.
				let most = Mmco::MaxLong(sps.max_num_ref_frames.into());
				decoder.dpb.mark(frame_num, &Marking::Adaptive(vec![most]))?;
				// Nothing before the join is known to be missing, and order counts may start anywhere.
				// A non-reference picture leaves both for the next one, which may repeat its
				// frame_num (7.4.3).
				decoder.prev_ref_frame_num = (frame_num + max_frame_num(sps) - 1) % max_frame_num(sps);
				decoder.poc_tracker.seed_join(0, 0, first.header.pic_order_cnt_lsb);
			}
			decoder.decode_picture(&first, stream, timestamp)?;
			decoder.active = Some(Arc::clone(sps));
			Ok(())
		})
	}

	/// Keep DPB metadata and handles, never a copy of the surfaces. Output only
	/// appends during submit. Parameter sets received by the parser stay received.
	fn try_update(&mut self, update: impl FnOnce(&mut Self) -> anyhow::Result<()>) -> anyhow::Result<()> {
		let dpb = self.dpb.clone();
		let ready = self.ready.len();
		let sequence = self.sequence.clone();
		let active = self.active.clone();
		let poc_tracker = self.poc_tracker;
		let prev_ref_frame_num = self.prev_ref_frame_num;
		self.rebuilt_context = false;
		if let Err(error) = update(self) {
			let keep_sequence = self.rebuilt_context;
			let sequence_changed = match (&sequence, &self.sequence) {
				(Some(old), Some(current)) => old.format != current.format,
				(None, None) => false,
				_ => true,
			};
			// Restore the metadata transaction in either case. A size change
			// also restores the healthy old sequence below, while a same-size
			// rebuild keeps its replacement context.
			self.dpb = dpb;
			self.ready.truncate(ready);
			if (!keep_sequence || sequence_changed) && self.health.check().is_ok() {
				self.sequence = sequence;
			}
			self.active = active;
			self.poc_tracker = poc_tracker;
			self.prev_ref_frame_num = prev_ref_frame_num;
			return Err(error);
		}
		self.rebuilt_context = false;
		Ok(())
	}

	fn decode_picture(&mut self, first: &Slice, mut stream: &[u8], timestamp: u64) -> anyhow::Result<()> {
		let mut picture = self.begin_picture(first, timestamp)?;
		self.decode_slice(&mut picture, first)?;
		while let Some(slice) = self.next_slice(&mut stream)? {
			if slice.header.first_mb_in_slice == 0 {
				return Err(anyhow!(DecodeErrorKind::Limit).context("access unit starts a second H.264 picture"));
			}
			if !first.same_picture(&slice) {
				bail!("H.264 continuation slice belongs to a different picture");
			}
			self.decode_slice(&mut picture, &slice)?;
		}
		self.finish_picture(picture)
	}

	fn next_slice<'a>(&mut self, stream: &mut &'a [u8]) -> anyhow::Result<Option<Slice<'a>>> {
		loop {
			let Some((nalu, raw_bytes)) = next_nalu(stream, self.parser.max_nal_bytes())? else {
				return Ok(None);
			};
			let nal = nalu.header;
			// The parser charges the unit's whole Annex B length, padding and leading zeros
			// included, against the SPS it refers to. It stores every SPS it reads, in scope or
			// not, so its budget follows the stream; a malformed SPS or PPS evicts the stored set
			// of its id, so the slices meant for its replacement fail.
			let unit = match self.parser.parse_unit(nalu, raw_bytes) {
				Ok(unit) => unit,
				// An extension's PPS names a subset SPS, which the parser doesn't store. No slice of
				// the base layer names that PPS, and one that does fails.
				Err(kodecs_h264::Error::Missing) if nal.type_ == NaluType::Pps => continue,
				Err(e) => {
					if nal.type_ == NaluType::SliceIdr {
						self.abandon_idr(None);
					}
					return Err(anyhow!(e).context(format!("parse a {:?} NAL unit", nal.type_)));
				}
			};
			let (header, sps, pps, raw) = match unit {
				Unit::Slice {
					header, sps, pps, raw, ..
				} => (header, sps, pps, raw),
				Unit::Sps { .. } | Unit::Pps { .. } => continue,
				// Data partitions B and C, and the SVC and MVC extensions, carry nothing the base
				// layer decodes.
				Unit::Unsupported { .. } | Unit::Other { .. } => {
					tracing::trace!("ignoring NAL unit of type {:?}", nal.type_);
					continue;
				}
			};
			if nal.type_ == NaluType::SliceDpa {
				return Err(anyhow!(DecodeErrorKind::Unsupported)
					.context("H.264 data partitioning is outside what VA-API decodes"));
			}
			if matches!(header.slice_type, SliceType::Sp | SliceType::Si) {
				if nal.type_ == NaluType::SliceIdr {
					self.abandon_idr(header.marking.as_ref());
				}
				return Err(anyhow!(DecodeErrorKind::Unsupported)
					.context(format!("H.264 {:?} slice: {SCOPE}", header.slice_type)));
			}
			// A decoder may discard redundant pictures when the primary one decodes (7.4.3).
			if header.redundant_pic_cnt > 0 {
				continue;
			}
			return Ok(Some(Slice {
				header,
				sps,
				pps,
				nal,
				data: raw,
			}));
		}
	}

	/// Restarts, and forgets the learned reorder shortfall the next stream would
	/// otherwise inherit.
	fn reset(&mut self) {
		self.restart();
		self.dpb = Dpb::new(Late::Tolerate);
	}

	/// Moves the DPB to the ready queue and forgets the state the next sequence
	/// must not inherit. The same encoder wrote it, so the reorder shortfall stays.
	fn restart(&mut self) {
		self.drain();
		self.dpb.clear();
		self.active = None;
		self.poc_tracker.reset();
		self.prev_ref_frame_num = 0;
	}

	/// Applies the boundary of an IDR that cannot be submitted, so that no later
	/// picture predicts from the sequence it ended. Without a parsed `marking`,
	/// the prior pictures are output.
	fn abandon_idr(&mut self, marking: Option<&Marking>) {
		if matches!(marking, Some(Marking::Idr(true, _))) {
			self.dpb.clear();
		}
		self.restart();
	}

	/// Moves everything left in the DPB to the ready queue.
	fn drain(&mut self) {
		let mut out = Vec::new();
		self.dpb.flush(&mut out);
		self.output(out);
	}

	/// Queues what the DPB put out.
	fn output(&mut self, out: Vec<Held>) {
		self.ready.extend(out.into_iter().map(|held| held.target));
	}

	/// The pictures the DPB holds, for reference or output.
	fn held(&self) -> impl Iterator<Item = &Handle> {
		self.dpb.frames().filter_map(|frame| Some(&frame.handle?.target))
	}

	/// Applies `sps` to the DPB limits, rebuilding the VA config, context, and
	/// surface pool if it changes anything they depend on.
	fn apply_sps(&mut self, sps: &Sps) -> anyhow::Result<()> {
		let format = h264_format(sps)?;
		let limits = dpb::Limits::new(sps)?;
		if self.sequence.as_ref().map(|sequence| &sequence.format) != Some(&format) {
			self.sequence = Some(Sequence::new_with_health(
				&self.display,
				format,
				self.bounds.depth,
				Rc::clone(&self.health),
			)?);
		}

		// C.4.5.3: the DPB limits follow the active SPS whether or not the VA
		// state has to be rebuilt.
		self.dpb.configure(&limits);
		Ok(())
	}

	/// Starts a picture: computes its order count, and hands the driver the
	/// picture parameters.
	fn begin_picture(&mut self, slice: &Slice, timestamp: u64) -> anyhow::Result<CurrentPicture> {
		let (sps, pps) = (&*slice.sps, &*slice.pps);
		let (pic, poc_update) = self.init_current_pic(slice, sps)?;
		// What that or a gap before it discarded may have failed to sync.
		self.health.check()?;

		// `submit` applies the SPS before beginning the picture.
		let sequence = self.sequence.as_ref().expect("sequence built by apply_sps");
		let handle = sequence.handle(timestamp)?;

		let mut picture = Picture::new(Rc::clone(&sequence.context), handle.clone());
		let references = declared_references(sps, self.radeonsi);
		let pic_param = build_pic_param(
			&slice.header,
			&pic,
			handle.surface.id(),
			&self.dpb,
			sps,
			pps,
			references,
		);
		picture.add_param(&pic_param)?;
		let iq = build_iq_matrix(sps, pps);
		picture.add_param(&iq)?;

		tracing::trace!("starting picture POC {}", pic.poc());
		Ok(CurrentPicture {
			pic,
			poc_update,
			handle,
			picture,
		})
	}

	/// Hands the driver one slice: its parameters, its reference lists, and the
	/// slice NAL itself.
	fn decode_slice(&self, current: &mut CurrentPicture, slice: &Slice) -> anyhow::Result<()> {
		// A VA slice parameter carries both of these in 16 bits, so refuse what
		// would otherwise be truncated into a plausible wrong offset. Only a
		// picture past 65536 macroblocks, which is beyond 8K, gets close.
		if slice.header.first_mb_in_slice > u32::from(u16::MAX) {
			return Err(anyhow!(DecodeErrorKind::Limit).context(format!(
				"slice starts at macroblock {}, past what a VA slice parameter addresses",
				slice.header.first_mb_in_slice
			)));
		}
		if slice.header.header_bit_size > usize::from(u16::MAX) {
			return Err(anyhow!(DecodeErrorKind::Limit).context(format!(
				"slice header is {} bits long, past what a VA slice parameter addresses",
				slice.header.header_bit_size
			)));
		}

		let lists = self
			.dpb
			.lists(&slice.header, current.pic.poc())
			.context("build the reference picture lists")?;
		for held in lists.iter().flatten().flatten().filter_map(|frame| frame.handle) {
			held.target.check_reference()?;
		}
		let [list0, list1] = &lists;
		let real = |list: &dpb::List<'_, Held>| list.iter().flatten().any(|frame| frame.handle.is_some());
		match slice.header.slice_type {
			SliceType::P if !real(list0) => {
				return Err(anyhow!(DecodeErrorKind::MissingReference).context("P slice has no real reference picture"))
			}
			SliceType::B if !real(list0) || !real(list1) => {
				return Err(anyhow!(DecodeErrorKind::MissingReference)
					.context("B slice has no real reference picture in both lists"))
			}
			_ => {}
		}

		let slice_param = build_slice_param(&slice.header, slice.data.len(), list0, list1, &slice.pps);
		current.picture.add_param(&slice_param)?;
		current
			.picture
			.add_bytes(bindings::VABufferType::VASliceDataBufferType, slice.data)?;

		Ok(())
	}

	/// Submits the picture to the hardware, then commits the reference marking and bumping the
	/// specification calls for once a picture is decoded.
	///
	/// Both run on a copy of the DPB first, so the driver never sees a picture they refuse.
	fn finish_picture(&mut self, current: CurrentPicture) -> anyhow::Result<()> {
		let CurrentPicture {
			mut pic,
			poc_update,
			handle,
			picture,
		} = current;

		let mut dpb = self.dpb.clone();
		let mut output = Vec::new();
		let mut mark = Mark::Unused;
		if pic.reference {
			let marking = pic.marking.take().unwrap_or(Marking::Sliding);
			mark = dpb.mark(pic.frame_num, &marking).context("mark the references")?;
			if matches!(marking, Marking::Adaptive(ops) if ops.contains(&Mmco::ForgetAll)) {
				// C.4.5.3 clause 3: a picture with memory_management_control_operation
				// equal to 5 empties the DPB.
				dpb.flush(&mut output);
				pic.start_over();
			}
		}

		// C.4.4 and C.4.5: free what the marking released, then store or output.
		let stored = dpb::Picture {
			frame_num: pic.frame_num,
			poc: pic.poc(),
			mark,
		};
		let held = Held {
			target: Rc::clone(&handle),
			field_order_cnt: pic.field_order_cnt,
		};
		// The marking left no room for it among the references.
		dpb.store(stored, Some(held), &mut output)
			.context(DecodeErrorKind::Limit)
			.context("store picture in DPB")?;
		if dpb.shortfall() > self.dpb.shortfall() {
			tracing::warn!(
				poc = pic.poc(),
				more = dpb.shortfall(),
				"H.264 stream reorders more than its SPS declares, so more pictures wait for output"
			);
		}

		if let Err(error) = run(picture, self.held()) {
			if error.is_mid() {
				self.rebuild_context(handle)?;
				self.rebuilt_context = true;
			}
			return Err(error.into_anyhow());
		}

		self.dpb = dpb;
		self.output(output);
		if pic.reference {
			self.prev_ref_frame_num = pic.frame_num;
		}
		self.poc_tracker.commit(poc_update);
		retire(&self.ready, self.held(), self.bounds.depth);
		self.health.check()
	}

	/// Replaces a context left mid-picture by a render or end failure, once `failed`, the picture's
	/// target, and every picture before it are idle.
	///
	/// The snapshot [`Self::try_update`] restores needs no sync of its own: every picture the
	/// transaction evicted was due for output, so it is in the ready queue or already received.
	fn rebuild_context(&mut self, failed: Handle) -> anyhow::Result<()> {
		let handles: Vec<_> = self
			.ready
			.iter()
			.cloned()
			.chain(self.held().cloned())
			.chain([failed])
			.collect();
		for handle in handles {
			if let Err(error) = handle.sync() {
				if self.health.check().is_err() {
					return Err(error);
				}
				// A corrupt picture can report Ready/Skipped with a decode
				// error. It is failed for references, but no longer owns DMA.
			}
		}
		let sequence = self.sequence.as_ref().context("missing decode sequence")?;
		self.sequence = Some(sequence.rebuild(&self.display, self.bounds.depth)?);
		Ok(())
	}

	/// Builds the picture for `slice`, emptying the DPB for an IDR.
	fn init_current_pic(&mut self, slice: &Slice, sps: &Sps) -> anyhow::Result<(Coded, PocUpdate)> {
		if slice.nal.type_ == NaluType::SliceIdr {
			// C.4.5.3 clause 2: an IDR bumps the whole DPB, unless
			// no_output_of_prior_pics_flag says to discard it instead (C.4.4).
			if matches!(slice.header.marking, Some(Marking::Idr(true, _))) {
				self.dpb.clear();
			} else {
				self.drain();
			}
			self.poc_tracker.reset();
			self.prev_ref_frame_num = 0;
		}
		let (poc, update) = self
			.poc_tracker
			.derive(slice.nal, &slice.header, sps)
			.context("picture order count overflows")?;
		let pic = Coded {
			frame_num: slice.header.frame_num,
			reference: slice.nal.ref_idc != 0,
			marking: slice.header.marking.clone(),
			field_order_cnt: [
				i32::try_from(poc.top_field_order_cnt)?,
				i32::try_from(poc.bottom_field_order_cnt)?,
			],
		};
		Ok((pic, update))
	}

	/// 8.2.5.2: invents the pictures for the frame numbers a lossy stream skipped,
	/// so reference marking keeps working.
	fn handle_frame_num_gap(&mut self, sps: &Sps, frame_num: u32) -> anyhow::Result<()> {
		if self.dpb.is_empty() {
			return Ok(());
		}

		if !sps.gaps_in_frame_num_allowed {
			return Err(anyhow!(DecodeErrorKind::MissingReference).context(format!(
				"invalid frame_num {frame_num}: assuming unintentional loss of pictures"
			)));
		}
		tracing::debug!("frame_num gap up to {frame_num}");

		let (inferred, tracker) = gap_pictures(&self.poc_tracker, self.prev_ref_frame_num, frame_num, sps)?;
		let mut out = Vec::new();
		for (frame_num, poc) in inferred {
			self.dpb
				.infer(frame_num, poc, &mut out)
				.context("store non-existing picture in DPB")?;
		}
		self.output(out);
		// The invented pictures are references, the last numbered just below this one (7.4.3). A
		// non-reference picture leaves it there, so the next must not find the same gap again.
		self.prev_ref_frame_num = (frame_num + max_frame_num(sps) - 1) % max_frame_num(sps);
		self.poc_tracker = tracker;

		Ok(())
	}
}

/// A slice the parser read, with the parameter sets it parsed against and the NAL unit that
/// holds it.
struct Slice<'a> {
	header: SliceHeader,
	sps: Arc<Sps>,
	pps: Arc<Pps>,
	nal: NaluHeader,
	/// The NAL unit from its header on, emulation prevention included.
	data: &'a [u8],
}

impl Slice<'_> {
	/// 7.4.1.2.4 for progressive pictures. The SPS cannot be replaced between slices. A PPS may
	/// be sent again, but only unchanged, since the driver holds one for the whole picture.
	fn same_picture(&self, other: &Self) -> bool {
		Arc::ptr_eq(&self.sps, &other.sps)
			&& self.pps == other.pps
			&& self.header.marking == other.header.marking
			&& PictureId::new(self.nal, &self.header, &self.sps).same_picture(&PictureId::new(
				other.nal,
				&other.header,
				&other.sps,
			))
	}
}

/// The picture currently being assembled, held across the slices that make it up.
struct CurrentPicture {
	pic: Coded,
	poc_update: PocUpdate,
	/// Handle to the surface the driver renders into.
	handle: Handle,
	picture: Picture<crate::PictureNew, Handle>,
}

/// A coded frame's numbering and marking.
struct Coded {
	frame_num: u32,
	/// `nal_ref_idc` is not 0.
	reference: bool,
	/// The slice header's reference marking, or `None` for a picture that is no reference.
	marking: Option<Marking>,
	/// `TopFieldOrderCnt` and `BottomFieldOrderCnt`.
	field_order_cnt: [i32; 2],
}

impl Coded {
	/// `PicOrderCnt` (8-1).
	fn poc(&self) -> i32 {
		let [top, bottom] = self.field_order_cnt;
		top.min(bottom)
	}

	/// After `memory_management_control_operation` 5 the picture counts as `frame_num` 0 (7.4.3),
	/// and its fields' order counts only relative to each other (8.2.1). They saturate for a
	/// stream whose fields are further apart than an `i32` holds, which no conforming one is.
	fn start_over(&mut self) {
		let poc = self.poc();
		self.frame_num = 0;
		self.field_order_cnt = self.field_order_cnt.map(|count| count.saturating_sub(poc));
	}
}

/// What the DPB keeps of a decoded picture.
#[derive(Clone)]
struct Held {
	target: Handle,
	/// `TopFieldOrderCnt` and `BottomFieldOrderCnt`, which the driver wants of each reference.
	field_order_cnt: [i32; 2],
}

/// A decoded picture: the surface holding it plus what the caller needs to read
/// it back. Cloned into the DPB, so the surface is not recycled while it is still
/// a reference or still waiting to be output.
type Handle = Rc<Target>;

struct Target {
	// Pin just the reference surfaces, never their own pending work: an IPPP
	// chain must not retain an entire GOP. None before submission and after sync.
	pending: Cell<Option<Vec<Arc<PooledSurface>>>>,
	// The DPB may retain a picture after a failed receive.
	failed: Cell<Option<VaError>>,
	sequence: Rc<Sequence>,
	surface: Arc<PooledSurface>,
	timestamp: u64,
	width: u32,
	height: u32,
}

impl Target {
	fn sync(&self) -> anyhow::Result<()> {
		if let Some(references) = self.pending.take() {
			match self.surface.get().sync_checked() {
				Ok(()) => {}
				Err(error) => {
					if error.ambiguous {
						self.sequence.health.0.set(Some(Fault::Ambiguous(error.error)));
						self.pending.set(Some(references));
						self.retain();
					}
					self.failed.set(Some(error.error));
				}
			}
		}
		if let Some(status) = self.failed.get() {
			return Err(anyhow!(status).context("sync decoded picture"));
		}
		Ok(())
	}

	/// Keeps what the driver may still touch for this picture from ever being destroyed: its
	/// surface, the references it reads, and the context decoding it.
	fn retain(&self) {
		self.surface.retire();
		for reference in self.pending.take().into_iter().flatten() {
			reference.retire();
		}
		std::mem::forget(Rc::clone(&self.sequence));
	}

	fn check_reference(&self) -> anyhow::Result<()> {
		if let Some(status) = self.failed.get() {
			return Err(anyhow!(status)
				.context(format!("reference at timestamp {} failed to decode", self.timestamp))
				.context(DecodeErrorKind::MissingReference));
		}
		Ok(())
	}
}

impl Drop for Target {
	fn drop(&mut self) {
		// A discarded (e.g. no_output_of_prior_pics) picture can still be writing. A failed sync
		// reaches the caller through the session's health.
		if !self.sequence.health.is_ambiguous() {
			let _ = self.sync();
		}
		// Once one picture may be wedged, so may any other, and the one a failed render or end
		// call left begun is still its context's target.
		if self.sequence.health.is_ambiguous() {
			self.retain();
		}
	}
}

impl std::borrow::Borrow<Surface<()>> for Handle {
	fn borrow(&self) -> &Surface<()> {
		self.surface.get()
	}
}

/// Whether the session still works, shared by the decoder and every picture it hands the driver.
#[derive(Default)]
struct Health(Cell<Option<Fault>>);

/// Why a session refuses further work, with the driver status that did it.
#[derive(Clone, Copy)]
enum Fault {
	/// Its context could not be rebuilt. Every picture was idle by then, so nothing leaks.
	Closed(VaError),
	/// A failed sync left it unknown whether the driver is done with a picture, so every VA handle
	/// the session holds is retained.
	Ambiguous(VaError),
}

impl Health {
	/// Fails a poisoned session with the driver error behind it.
	fn check(&self) -> anyhow::Result<()> {
		match self.0.get() {
			None => Ok(()),
			Some(Fault::Closed(status) | Fault::Ambiguous(status)) => {
				Err(driver_error(anyhow!(status), status).context("decoder session is poisoned"))
			}
		}
	}

	fn is_ambiguous(&self) -> bool {
		matches!(self.0.get(), Some(Fault::Ambiguous(_)))
	}
}

/// Marks `error` as the driver's fault, whatever a stream error of the same `status` would mean.
fn driver_error(error: anyhow::Error, status: VaError) -> anyhow::Error {
	error.context(DecodeErrorKind::Driver(status))
}

/// What [`check_scope`] admits.
const SCOPE: &str = "only progressive 8-bit 4:2:0 up to High profile, within its level, decodes";

/// Refuses a sequence outside the decoder's scope, which the parser takes for other uses.
fn check_scope(sps: &Sps) -> anyhow::Result<()> {
	sps.check_decoder_scope()
		.with_context(|| format!("H.264 SPS {}: unsupported or invalid syntax ({SCOPE})", sps.id))
}

/// Returns what an H.264 sequence's VA state is built for.
///
/// The submit path checks the SPS scope before admitting the sequence. This
/// also rejects a crop that leaves nothing visible.
fn h264_format(sps: &Sps) -> anyhow::Result<Format> {
	let (right, bottom) = match sps.crop {
		Some(crop) if crop.left != 0 || crop.top != 0 => {
			return Err(anyhow!(DecodeErrorKind::Unsupported).context("left and top H.264 cropping is not supported"))
		}
		Some(crop) => (crop.right, crop.bottom),
		None => (0, 0),
	};
	let coded = (16 * sps.width_mbs, 16 * sps.height_mbs);
	Ok(Format {
		codec: Codec::H264,
		profile: va_profile(sps.profile)?,
		coded,
		visible: (coded.0 - right, coded.1 - bottom),
		max_dpb_frames: dpb::Limits::new(sps)?.size(),
	})
}

/// What the VA config, context, and surface pool of a sequence are built for.
/// A change in any of it rebuilds them.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Format {
	codec: Codec,
	profile: VAProfile::Type,
	coded: (u32, u32),
	/// The size after cropping, which is what a [`Frame`] reports.
	visible: (u32, u32),
	/// The most pictures the DPB holds, which bounds what the pool keeps free.
	max_dpb_frames: usize,
}

/// The VA state for one coded video sequence.
struct Sequence {
	staging: Arc<Mutex<Readback>>,
	format: Format,
	health: Rc<Health>,
	pool: SurfacePool,
	// Drop order: the context must go before the config it was created from.
	context: Rc<Context>,
	_config: VaConfig,
}

impl Sequence {
	#[cfg(test)]
	fn new(display: &Display, format: Format, depth: NonZeroUsize) -> anyhow::Result<Rc<Self>> {
		Self::new_with_health(display, format, depth, Rc::default())
	}

	fn new_with_health(
		display: &Display,
		format: Format,
		depth: NonZeroUsize,
		health: Rc<Health>,
	) -> anyhow::Result<Rc<Self>> {
		let attrs = vec![VAConfigAttrib {
			type_: VAConfigAttribType::VAConfigAttribRTFormat,
			value: VA_RT_FORMAT_YUV420,
		}];
		let config = display
			.create_config(attrs, format.profile, VAEntrypoint::VAEntrypointVLD)
			.context("create VA config")?;
		let mut limits = [
			VAConfigAttrib {
				type_: VAConfigAttribType::VAConfigAttribMaxPictureWidth,
				value: 0,
			},
			VAConfigAttrib {
				type_: VAConfigAttribType::VAConfigAttribMaxPictureHeight,
				value: 0,
			},
		];
		for limit in &mut limits {
			// A driver that cannot answer reports no limit, and still refuses a context past it.
			if display
				.get_config_attributes(
					format.profile,
					VAEntrypoint::VAEntrypointVLD,
					std::slice::from_mut(limit),
				)
				.is_err()
			{
				limit.value = crate::VA_ATTRIB_NOT_SUPPORTED;
			}
		}
		let (coded_width, coded_height) = format.coded;
		if limits[0].value != crate::VA_ATTRIB_NOT_SUPPORTED && coded_width > limits[0].value {
			return Err(anyhow!(DecodeErrorKind::Limit).context(format!(
				"coded picture width {coded_width} exceeds VA limit {}",
				limits[0].value
			)));
		}
		if limits[1].value != crate::VA_ATTRIB_NOT_SUPPORTED && coded_height > limits[1].value {
			return Err(anyhow!(DecodeErrorKind::Limit).context(format!(
				"coded picture height {coded_height} exceeds VA limit {}",
				limits[1].value
			)));
		}
		let context = display
			.create_context::<()>(&config, coded_width, coded_height, None, true)
			.context("create VA context")?;

		let (width, height) = format.visible;
		tracing::info!(
			"VA-API {:?} sequence: {width}x{height} visible, {coded_width}x{coded_height} coded, \
			 VA profile {}, DPB {} frames",
			format.codec,
			format.profile,
			format.max_dpb_frames
		);

		// Reuse a full burst plus the DPB. Outstanding exports can increase the
		// live set, but need not inflate the idle pool.
		let capacity = format.max_dpb_frames + depth.get();
		Ok(Rc::new(Self {
			staging: Default::default(),
			pool: SurfacePool::new(
				display,
				(coded_width, coded_height),
				// Decoded pictures leave as exported DMA-BUFs, which some drivers lay out
				// differently, or refuse, for a surface not allocated to be exported.
				UsageHint::USAGE_HINT_DECODER | UsageHint::USAGE_HINT_EXPORT,
				capacity,
			),
			format,
			health,
			context,
			_config: config,
		}))
	}

	/// Replaces the VA state after a picture that failed part way wedged its context.
	///
	/// The caller has synced every picture that can outlive the context, so a failure closes the
	/// session without leaking anything.
	fn rebuild(&self, display: &Display, depth: NonZeroUsize) -> anyhow::Result<Rc<Self>> {
		self.context.destroy();
		Self::new_with_health(display, self.format.clone(), depth, Rc::clone(&self.health)).map_err(|error| {
			let status = error
				.downcast_ref()
				.copied()
				.unwrap_or(VaError::status(bindings::VA_STATUS_ERROR_OPERATION_FAILED));
			self.health.0.set(Some(Fault::Closed(status)));
			driver_error(error, status).context("rebuild VA decode context")
		})
	}

	/// Returns a surface to decode a picture coded at `timestamp` into.
	fn handle(self: &Rc<Self>, timestamp: u64) -> anyhow::Result<Handle> {
		let (width, height) = self.format.visible;
		Ok(Rc::new(Target {
			sequence: Rc::clone(self),
			pending: Cell::new(None),
			failed: Cell::new(None),
			surface: Arc::new(self.pool.alloc()?),
			timestamp,
			width,
			height,
		}))
	}
}

/// libva consumes parameter buffers by EndPicture. The context orders GPU
/// reference reads. Pin every named surface until the target itself completes.
#[derive(Debug)]
pub(super) enum RunError {
	Before(anyhow::Error),
	Mid(anyhow::Error),
}

impl RunError {
	fn is_mid(&self) -> bool {
		matches!(self, Self::Mid(_))
	}

	fn into_anyhow(self) -> anyhow::Error {
		match self {
			Self::Before(error) | Self::Mid(error) => error,
		}
	}
}

impl std::fmt::Display for RunError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Before(error) | Self::Mid(error) => error.fmt(f),
		}
	}
}

impl std::error::Error for RunError {}

fn run<'a>(
	picture: Picture<crate::PictureNew, Handle>,
	references: impl Iterator<Item = &'a Handle>,
) -> Result<(), RunError> {
	let pinned = references.map(|handle| Arc::clone(&handle.surface)).collect();
	let picture = picture
		.begin::<()>()
		.map_err(|error| RunError::Before(anyhow!(error).context("picture begin")))?;
	// A failure from here on may leave the driver at work on it too.
	picture.as_ref().pending.set(Some(pinned));
	picture
		.render()
		.map_err(|error| RunError::Mid(anyhow!(error).context("picture render")))?
		.end()
		.map_err(|error| RunError::Mid(anyhow!(error).context("picture end")))?;
	Ok(())
}

/// Finishes the oldest pictures while more than `depth` distinct pinned surfaces are outside the
/// DPB and ready queue. Each pending picture otherwise keeps its evicted references alive until
/// receipt, making the number of live surfaces grow quadratically on a hostile stream.
///
/// Stops at an ambiguous sync, which the caller finds in the session's [`Health`].
fn retire<'a>(ready: &'a [Handle], dpb: impl Iterator<Item = &'a Handle>, depth: NonZeroUsize) {
	use std::collections::HashSet;

	let held: Vec<&Handle> = ready.iter().chain(dpb).collect();
	let own: HashSet<_> = held.iter().map(|handle| handle.surface.id()).collect();
	for oldest in &held {
		let mut extra = HashSet::new();
		for handle in &held {
			let pins = handle.pending.take();
			extra.extend(pins.iter().flatten().map(|pin| pin.id()).filter(|id| !own.contains(id)));
			handle.pending.set(pins);
		}
		if extra.len() <= depth.get() {
			return;
		}
		// Target::sync preserves any failure for receipt through Target::failed.
		if oldest.sync().is_err() && oldest.sequence.health.is_ambiguous() {
			return;
		}
	}
}

/// Returns `MaxFrameNum`.
fn max_frame_num(sps: &Sps) -> u32 {
	1 << sps.log2_max_frame_num
}

/// One lazy NV12 copy image per sequence, shared with exported frames after a sequence change.
#[derive(Default)]
struct Readback {
	format: Option<crate::VAImageFormat>,
	image: Option<crate::image::Created>,
}

/// The target is already synced and cannot return to its pool during this read.
/// Concurrent downloads of the same export hold its per-surface lock throughout.
fn read_back(
	surface: &Surface<()>,
	visible: (u32, u32),
	staging: &Mutex<Readback>,
	out: &mut Vec<u8>,
) -> anyhow::Result<()> {
	// Safe because only the pool can make this surface writable again.
	match unsafe { Image::derive_from(surface, visible) } {
		Ok(image) if image.image().format.fourcc == VA_FOURCC_NV12 => {
			return pack_nv12(&image, visible, out);
		}
		Ok(_) => tracing::debug!("derived image is not NV12, copying instead"),
		Err(e) => tracing::debug!("vaDeriveImage unavailable ({e:?}), copying instead"),
	}
	let mut staging = staging.lock().map_err(|_| anyhow!("readback lock poisoned"))?;
	let image = match staging.image.take() {
		Some(image) => Image::get(surface, image, surface.size(), visible),
		None => {
			let format = match staging.format {
				Some(format) => format,
				None => {
					let format = surface
						.display()
						.query_image_formats()?
						.into_iter()
						.find(|format| format.fourcc == VA_FOURCC_NV12)
						.context("driver has no NV12 image format")?;
					staging.format = Some(format);
					format
				}
			};
			Image::create_from(surface, format, surface.size(), visible)
		}
	}
	.context("vaGetImage into an NV12 image")?;
	pack_nv12(&image, visible, out)?;
	staging.image = Some(image.recycle()?);
	Ok(())
}

fn pack_nv12(image: &Image<'_>, (width, height): (u32, u32), out: &mut Vec<u8>) -> anyhow::Result<()> {
	anyhow::ensure!(
		width != 0 && height != 0 && width.is_multiple_of(2) && height.is_multiple_of(2),
		"NV12 dimensions need nonzero even 4:2:0 dimensions, got {width}x{height}"
	);
	let va_image = image.image();
	let (width, height) = (width as usize, height as usize);
	let total = height
		.checked_add(height / 2)
		.and_then(|rows| width.checked_mul(rows))
		.context("NV12 dimensions overflow")?;
	out.clear();
	out.try_reserve(total)?;
	for (plane, rows) in [height, height / 2].into_iter().enumerate() {
		copy_plane(
			out,
			image.as_ref(),
			va_image.offsets[plane] as usize,
			va_image.pitches[plane] as usize,
			width,
			rows,
		)?;
	}
	Ok(())
}

/// Copies `rows` rows of `width` bytes out of a strided plane.
fn copy_plane(
	dst: &mut Vec<u8>,
	src: &[u8],
	offset: usize,
	pitch: usize,
	width: usize,
	rows: usize,
) -> anyhow::Result<()> {
	crate::image::validate_strided_plane(src.len(), offset, pitch, width, rows)?;
	if rows
		.checked_mul(width)
		.is_none_or(|len| len > dst.capacity() - dst.len())
	{
		bail!("VA image plane (offset {offset}, pitch {pitch}) does not hold {rows} rows of {width} bytes");
	}

	for row in 0..rows {
		let from = offset + row * pitch;
		dst.extend_from_slice(&src[from..from + width]);
	}

	Ok(())
}

/// Checks that `display`'s driver can decode `codec`, or streams of `profile` alone when one is named.
///
/// `profile` is the H.264 `profile_idc` or H.265 `general_profile_idc`, as the
/// parameter sets and codec strings such as `avc1.640028` carry it. Without one
/// this is what [`Decoder::new`] needs of a render node, which a stream in a
/// profile the driver lacks still fails on at its first picture.
///
/// High 10, High 4:2:2, and Main 10 fail: [`Decoder`] takes only their 8-bit
/// 4:2:0 streams, which the number does not tell from the rest. For a stream
/// known to be one, ask about High, 100, or Main, 1, which it decodes as.
///
/// # Errors
///
/// Fails unless the driver offers `VAEntrypointVLD` for `profile`, or without
/// one for a Constrained Baseline, Main, or High profile (H.264) or for the Main
/// profile (H.265). Fails for a profile [`Decoder`] does not decode on any driver, and
/// when the driver cannot be asked.
pub fn probe(display: &Display, codec: Codec, profile: Option<u8>) -> anyhow::Result<()> {
	check_codec(codec)?;
	let accepted = match (codec, profile) {
		(Codec::H264, None) => vec![
			VAProfile::VAProfileH264ConstrainedBaseline,
			VAProfile::VAProfileH264Main,
			VAProfile::VAProfileH264High,
		],
		(Codec::H264, Some(idc)) => match Profile::new(idc) {
			profile @ (Profile::High10 | Profile::High422P) => bail!("{profile:?} allows more than 8-bit 4:2:0"),
			profile => vec![va_profile(profile)?],
		},
		// Main and Main Still Picture, which are 8-bit 4:2:0 alone.
		(Codec::H265, None | Some(1 | 3)) => vec![VAProfile::VAProfileHEVCMain],
		(Codec::H265, Some(idc)) => bail!("unsupported H.265 general_profile_idc {idc}"),
		(Codec::Av1, _) => vec![],
	};
	let profiles = display
		.query_config_profiles()
		.map_err(|e| anyhow!("query VA profiles: {e:?}"))?;

	let supported = profiles
		.into_iter()
		.filter(|profile| accepted.contains(profile))
		.any(|profile| {
			display
				.query_config_entrypoints(profile)
				.is_ok_and(|entrypoints| entrypoints.contains(&VAEntrypoint::VAEntrypointVLD))
		});

	if !supported {
		match profile {
			Some(profile) => bail!("driver exposes no {codec:?} decode entrypoint for profile {profile}"),
			None => bail!("driver exposes no {codec:?} decode entrypoint"),
		}
	}

	Ok(())
}

fn check_codec(codec: Codec) -> anyhow::Result<()> {
	anyhow::ensure!(codec != Codec::Av1, "AV1 decoding is not supported");
	Ok(())
}

/// Maps the SPS profile onto the VA profile to open the config with.
fn va_profile(profile: Profile) -> anyhow::Result<VAProfile::Type> {
	Ok(match profile {
		// VA-API has no plain Baseline profile, and the picture parameter buffer
		// has no way to describe the FMO and ASO tools that are all that separate
		// it from Constrained Baseline (num_slice_groups_minus1 is pinned to 0
		// below), so both map here. A stream that really uses them decodes wrong
		// rather than not at all, which no encoder in this decade emits.
		Profile::Baseline => VAProfile::VAProfileH264ConstrainedBaseline,
		Profile::Main | Profile::Extended => VAProfile::VAProfileH264Main,
		// `check_scope` refuses other bit depths and chroma formats, so a High10 or
		// High422 SPS only reaches here when its samples are 8-bit 4:2:0.
		Profile::High | Profile::High10 | Profile::High422P => VAProfile::VAProfileH264High,
		other => {
			return Err(anyhow!(DecodeErrorKind::Unsupported).context(format!("unsupported H.264 profile {other:?}")))
		}
	})
}

/// 8.2.5.2: the `frame_num` and order count of each frame to infer for the gap before `frame_num`,
/// once the field order counts of every frame in it are known to be in range, and the picture-order
/// state after it.
///
/// Each count follows from `previous` alone: a gap wraps `frame_num` at most once, so `previous`
/// finds the wrap from either side of it.
fn gap_pictures(
	previous: &PocTracker,
	prev_ref_frame_num: u32,
	frame_num: u32,
	sps: &Sps,
) -> anyhow::Result<(Vec<(u32, i32)>, PocTracker)> {
	let modulus = max_frame_num(sps);
	let infer = |frame_num| {
		let offset = previous.frame_num_offset(modulus, frame_num)?;
		let poc = PocTracker::inferred(&sps.pic_order_cnt, offset, frame_num)?;
		Ok((frame_num, poc))
	};
	let overflow = |error: kodecs_h264::Error| anyhow!(error).context("picture order count overflows");
	let first = (prev_ref_frame_num + 1) % modulus;
	let missing = (frame_num + modulus - first) % modulus;
	for step in gap_extremes(&sps.pic_order_cnt, missing) {
		infer((first + step) % modulus).map_err(overflow)?;
	}
	let pictures = dpb::Limits::new(sps)?
		.gap(prev_ref_frame_num, frame_num)
		.map(infer)
		.collect::<Result<_, _>>()
		.map_err(overflow)?;
	let last = (frame_num + modulus - 1) % modulus;
	let mut tracker = *previous;
	tracker.advance_gap(last, previous.frame_num_offset(modulus, last).map_err(overflow)?);
	Ok((pictures, tracker))
}

/// Enough frames of a gap `missing` long to bound the order counts of them all, rather than each of
/// up to `MaxFrameNum`.
///
/// The gap's absFrameNums are consecutive. Under type 2 a count grows with it; under
/// type 1, at each place in the cycle a count is linear in the cycle number. Either
/// way the extremes lie among the gap's first and last cycle length of frames.
fn gap_extremes(pic_order_cnt: &PicOrderCnt, missing: u32) -> impl Iterator<Item = u32> {
	let period = match pic_order_cnt {
		// Inferred frames have no order count.
		PicOrderCnt::Lsb { .. } => 0,
		// One more for an absFrameNum of 0, which falls outside the cycle.
		PicOrderCnt::Cycle {
			offset_for_ref_frame, ..
		} => offset_for_ref_frame.len() as u32 + 1,
		PicOrderCnt::Decode => 1,
	};
	let head = period.min(missing);
	let tail = missing.saturating_sub(period).max(head);
	(0..head).chain(tail..missing)
}

/// `picture_id` is `VA_INVALID_ID` for a frame inferred from a gap in `frame_num`.
fn va_picture(
	picture_id: bindings::VASurfaceID,
	frame_num: u32,
	mark: Mark,
	field_order_cnt: [i32; 2],
) -> bindings::VAPictureH264 {
	let (flags, frame_idx) = match mark {
		Mark::Long(index) => (VA_PICTURE_H264_LONG_TERM_REFERENCE, index),
		Mark::Short => (VA_PICTURE_H264_SHORT_TERM_REFERENCE, frame_num),
		Mark::Unused => (0, frame_num),
	};
	let [top, bottom] = field_order_cnt;
	bindings::VAPictureH264 {
		picture_id,
		frame_idx,
		flags,
		TopFieldOrderCnt: top,
		BottomFieldOrderCnt: bottom,
		va_reserved: Default::default(),
	}
}

/// The driver's view of a reference frame.
fn va_reference(frame: &dpb::Frame<'_, Held>) -> bindings::VAPictureH264 {
	let (surface, field_order_cnt) = match frame.handle {
		Some(held) => (held.target.surface.id(), held.field_order_cnt),
		None => (VA_INVALID_ID, [frame.poc; 2]),
	};
	va_picture(surface, frame.frame_num, frame.mark, field_order_cnt)
}

/// Builds the picture used to fill the array slots there is no reference for.
fn build_invalid_va_h264_pic() -> bindings::VAPictureH264 {
	bindings::VAPictureH264 {
		picture_id: VA_INVALID_ID,
		frame_idx: 0,
		flags: VA_PICTURE_H264_INVALID,
		TopFieldOrderCnt: 0,
		BottomFieldOrderCnt: 0,
		va_reserved: Default::default(),
	}
}

/// Ported from cros-codecs `build_iq_matrix` (BSD-3-Clause). VA-API wants the
/// scaling lists in raster order, the parameter sets carry them zig-zag.
fn build_iq_matrix(sps: &Sps, pps: &Pps) -> bindings::VAIQMatrixBufferH264 {
	const ZIGZAG_4X4: [usize; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];
	#[rustfmt::skip]
	const ZIGZAG_8X8: [usize; 64] = [
		0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27,
		20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51,
		58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
	];

	// A PPS without lists uses its SPS's, and an SPS without lists is flat (7.4.2.1.1).
	let flat = Matrix {
		lists_4x4: vec![16; 6 * 16],
		lists_8x8: vec![16; 2 * 64],
	};
	let matrix = pps.scaling.as_ref().or(sps.scaling.as_ref()).unwrap_or(&flat);

	let mut scaling_list4x4 = [[0u8; 16]; 6];
	for (list, src) in scaling_list4x4.iter_mut().zip(matrix.lists_4x4.as_chunks::<16>().0) {
		for (i, &value) in src.iter().enumerate() {
			list[ZIGZAG_4X4[i]] = value;
		}
	}

	let mut scaling_list8x8 = [[0u8; 64]; 2];
	for (list, src) in scaling_list8x8.iter_mut().zip(matrix.lists_8x8.as_chunks::<64>().0) {
		for (i, &value) in src.iter().enumerate() {
			list[ZIGZAG_8X8[i]] = value;
		}
	}

	bindings::VAIQMatrixBufferH264 {
		ScalingList4x4: scaling_list4x4,
		ScalingList8x8: scaling_list8x8,
		va_reserved: Default::default(),
	}
}

/// The `num_ref_frames` the driver is told: the SPS's `max_num_ref_frames`, or one more on AMD
/// for a stream that allows `frame_num` gaps.
///
/// With the SPS's own count, AMD GPUs stop writing pictures part way through MR4_TANDBERG_C and
/// MR5_TANDBERG_C, reporting no error, until the next picture that needs no reference. Any larger
/// count decodes them. Seen with Mesa 26.3.1 on a Radeon 610M and an RX 9070; Intel needs nothing.
fn declared_references(sps: &Sps, radeonsi: bool) -> u8 {
	let extra = u8::from(radeonsi && sps.gaps_in_frame_num_allowed);
	// The most a DPB holds (A.3.1).
	(sps.max_num_ref_frames + extra).min(16)
}

/// Ported from cros-codecs `build_pic_param` (BSD-3-Clause).
fn build_pic_param(
	hdr: &SliceHeader,
	pic: &Coded,
	surface_id: bindings::VASurfaceID,
	dpb: &Dpb<Held>,
	sps: &Sps,
	pps: &Pps,
	references: u8,
) -> bindings::VAPictureParameterBufferH264 {
	let mark = if pic.reference { Mark::Short } else { Mark::Unused };
	let curr_pic = va_picture(surface_id, pic.frame_num, mark, pic.field_order_cnt);

	let real = || dpb.frames().filter(|frame| frame.handle.is_some());
	let short_term = real().filter(|frame| frame.mark == Mark::Short);
	let long_term = real().filter(|frame| matches!(frame.mark, Mark::Long(_)));
	let mut refs = [build_invalid_va_h264_pic(); 16];
	for (slot, frame) in refs.iter_mut().zip(short_term.chain(long_term)) {
		*slot = va_reference(&frame);
	}

	let (pic_order_cnt_type, log2_max_lsb, delta_always_zero) = match sps.pic_order_cnt {
		PicOrderCnt::Lsb { log2_max_lsb } => (0, log2_max_lsb, false),
		PicOrderCnt::Cycle { delta_always_zero, .. } => (1, 4, delta_always_zero),
		PicOrderCnt::Decode => (2, 4, false),
	};
	let seq_fields = {
		let mut bits = bindings::_VAPictureParameterBufferH264__bindgen_ty_1__bindgen_ty_1::default();
		bits.set_chroma_format_idc(1);
		bits.set_residual_colour_transform_flag(0);
		bits.set_gaps_in_frame_num_value_allowed_flag(sps.gaps_in_frame_num_allowed as u32);
		bits.set_frame_mbs_only_flag(1);
		bits.set_mb_adaptive_frame_field_flag(0);
		bits.set_direct_8x8_inference_flag(sps.direct_8x8_inference as u32);
		// H.264 A.3.3.2.
		// This flag describes the encoder's wire-level choice for the A.3.3.2
		// sub-8x8 bi-prediction restriction. Keep the signalled level here even
		// when resource admission promotes an understated SPS.
		bits.set_MinLumaBiPredSize8x8((sps.level.value() >= 31) as u32);
		bits.set_log2_max_frame_num_minus4(u32::from(sps.log2_max_frame_num - 4));
		bits.set_pic_order_cnt_type(pic_order_cnt_type);
		bits.set_log2_max_pic_order_cnt_lsb_minus4(u32::from(log2_max_lsb - 4));
		bits.set_delta_pic_order_always_zero_flag(delta_always_zero as u32);
		bindings::_VAPictureParameterBufferH264__bindgen_ty_1 { bits }
	};

	let pic_fields = {
		let mut bits = bindings::_VAPictureParameterBufferH264__bindgen_ty_2__bindgen_ty_1::default();
		bits.set_entropy_coding_mode_flag(pps.entropy_coding_mode as u32);
		bits.set_weighted_pred_flag(pps.weighted_pred as u32);
		bits.set_weighted_bipred_idc(u32::from(pps.weighted_bipred_idc));
		bits.set_transform_8x8_mode_flag(pps.transform_8x8_mode as u32);
		bits.set_field_pic_flag(0);
		bits.set_constrained_intra_pred_flag(pps.constrained_intra_pred as u32);
		bits.set_pic_order_present_flag(pps.bottom_field_pic_order_in_frame_present as u32);
		bits.set_deblocking_filter_control_present_flag(pps.deblocking_filter_control_present as u32);
		bits.set_redundant_pic_cnt_present_flag(pps.redundant_pic_cnt_present as u32);
		bits.set_reference_pic_flag(pic.reference as u32);
		bindings::_VAPictureParameterBufferH264__bindgen_ty_2 { bits }
	};

	// The parser bounds the frame to 1055 macroblocks a side, the quantizer
	// parameters to -26..=25 from 26, and frame_num below 2^16.
	bindings::VAPictureParameterBufferH264 {
		CurrPic: curr_pic,
		ReferenceFrames: refs,
		picture_width_in_mbs_minus1: (sps.width_mbs - 1) as u16,
		picture_height_in_mbs_minus1: (sps.height_mbs - 1) as u16,
		bit_depth_luma_minus8: 0,
		bit_depth_chroma_minus8: 0,
		num_ref_frames: references,
		seq_fields,
		// FMO is not expressible in VA-API.
		num_slice_groups_minus1: 0,
		slice_group_map_type: 0,
		slice_group_change_rate_minus1: 0,
		pic_init_qp_minus26: (pps.pic_init_qp - 26) as i8,
		pic_init_qs_minus26: (pps.pic_init_qs - 26) as i8,
		chroma_qp_index_offset: pps.chroma_qp_index_offset as i8,
		second_chroma_qp_index_offset: pps.second_chroma_qp_index_offset as i8,
		pic_fields,
		frame_num: hdr.frame_num as u16,
		va_reserved: Default::default(),
	}
}

fn fill_ref_pic_list(list: &dpb::List<'_, Held>) -> [bindings::VAPictureH264; 32] {
	let mut pics = [build_invalid_va_h264_pic(); 32];
	for (slot, frame) in pics.iter_mut().zip(list) {
		if let Some(frame) = frame {
			*slot = va_reference(frame);
		}
	}
	pics
}

/// Ported from cros-codecs `build_slice_param` (BSD-3-Clause).
fn build_slice_param(
	hdr: &SliceHeader,
	slice_size: usize,
	list0: &dpb::List<'_, Held>,
	list1: &dpb::List<'_, Held>,
	pps: &Pps,
) -> bindings::VASliceParameterBufferH264 {
	let mut luma_weight_l0 = [0i16; 32];
	let mut luma_offset_l0 = [0i16; 32];
	let mut chroma_weight_l0 = [[0i16; 2]; 32];
	let mut chroma_offset_l0 = [[0i16; 2]; 32];

	let mut luma_weight_l1 = [0i16; 32];
	let mut luma_offset_l1 = [0i16; 32];
	let mut chroma_weight_l1 = [[0i16; 2]; 32];
	let mut chroma_offset_l1 = [[0i16; 2]; 32];

	// Explicit weighted prediction: the slice header carries weights for list 0
	// of P slices and both lists of B slices when the PPS asks for them.
	// Implicit (weighted_bipred_idc 2) is derived by the hardware. The parser
	// bounds each weight and offset to -128..=127.
	let weights = hdr.weights.as_ref();
	let fill = |weights: &[kodecs_h264::Weight],
	            luma_weight: &mut [i16; 32],
	            luma_offset: &mut [i16; 32],
	            chroma_weight: &mut [[i16; 2]; 32],
	            chroma_offset: &mut [[i16; 2]; 32]| {
		for (i, weight) in weights.iter().take(32).enumerate() {
			luma_weight[i] = weight.luma_weight as i16;
			luma_offset[i] = weight.luma_offset as i16;
			chroma_weight[i] = weight.chroma_weight.map(|w| w as i16);
			chroma_offset[i] = weight.chroma_offset.map(|o| o as i16);
		}
	};
	if let Some(weights) = weights {
		fill(
			&weights.l0,
			&mut luma_weight_l0,
			&mut luma_offset_l0,
			&mut chroma_weight_l0,
			&mut chroma_offset_l0,
		);
		fill(
			&weights.l1,
			&mut luma_weight_l1,
			&mut luma_offset_l1,
			&mut chroma_weight_l1,
			&mut chroma_offset_l1,
		);
	}
	let fill_l0 = weights.is_some();
	let fill_l1 = weights.is_some() && hdr.slice_type == SliceType::B;

	// The parser bounds the quantizer and the deblocking offsets to their VA
	// fields; the caller checked the macroblock and bit offsets.
	bindings::VASliceParameterBufferH264 {
		slice_data_size: slice_size as u32,
		slice_data_offset: 0,
		slice_data_flag: VA_SLICE_DATA_FLAG_ALL,
		slice_data_bit_offset: hdr.header_bit_size as u16,
		first_mb_in_slice: hdr.first_mb_in_slice as u16,
		slice_type: hdr.slice_type_raw % 5,
		direct_spatial_mv_pred_flag: hdr.direct_spatial_mv_pred as u8,
		num_ref_idx_l0_active_minus1: hdr.num_ref_idx_l0_active.saturating_sub(1),
		num_ref_idx_l1_active_minus1: hdr.num_ref_idx_l1_active.saturating_sub(1),
		cabac_init_idc: hdr.cabac_init_idc,
		slice_qp_delta: (hdr.slice_qp - pps.pic_init_qp) as i8,
		disable_deblocking_filter_idc: hdr.disable_deblocking_filter_idc,
		slice_alpha_c0_offset_div2: hdr.slice_alpha_c0_offset_div2 as i8,
		slice_beta_offset_div2: hdr.slice_beta_offset_div2 as i8,
		RefPicList0: fill_ref_pic_list(list0),
		RefPicList1: fill_ref_pic_list(list1),
		luma_log2_weight_denom: weights.map_or(0, |w| w.luma_log2_denom),
		chroma_log2_weight_denom: weights.map_or(0, |w| w.chroma_log2_denom),
		luma_weight_l0_flag: fill_l0 as u8,
		luma_weight_l0,
		luma_offset_l0,
		chroma_weight_l0_flag: fill_l0 as u8,
		chroma_weight_l0,
		chroma_offset_l0,
		luma_weight_l1_flag: fill_l1 as u8,
		luma_weight_l1,
		luma_offset_l1,
		chroma_weight_l1_flag: fill_l1 as u8,
		chroma_weight_l1,
		chroma_offset_l1,
		va_reserved: Default::default(),
	}
}

/// Takes the next non-empty Annex B unit, with what it took in the stream less its start code:
/// leading zeros, the unit, and padding. Unlike `Nalu::next`, a header that breaks the spec is an
/// error rather than skipped, since it may have been a replacement parameter set.
fn next_nalu<'a>(stream: &mut &'a [u8], max_bytes: usize) -> anyhow::Result<Option<(Nalu<'a>, usize)>> {
	loop {
		let before = stream.len();
		let Some(raw) = split_annex_b(stream, max_bytes).context("frame a NAL unit")? else {
			return Ok(None);
		};
		if !raw.is_empty() {
			let nalu = Nalu::new(raw, max_bytes).context("parse a NAL unit header")?;
			return Ok(Some((nalu, before - stream.len() - 3)));
		}
	}
}

#[cfg(test)]
mod conformance;
#[cfg(test)]
mod test;

#[cfg(test)]
mod tests {
	use std::process::Command;

	use super::*;
	use crate::testing::{ffmpeg_decode, inode, nv12_frame};

	/// Empty units are skipped, but a header that breaks the spec fails even as
	/// the last unit, where no later unit would trip the parser.
	#[test]
	fn a_malformed_header_is_an_error() {
		// An empty unit, an access unit delimiter with a zero byte of padding, then an SPS with
		// nal_ref_idc 0 (7.4.1).
		let bytes = [0, 0, 1, 0, 0, 0, 1, 0x09, 0x10, 0, 0, 0, 1, 0x07, 0x42, 0x00, 0x1e];
		let mut stream = &bytes[..];
		let (nalu, raw_bytes) = next_nalu(&mut stream, usize::MAX).unwrap().expect("a unit");
		assert_eq!(nalu.header.type_, NaluType::AuDelimiter);
		assert_eq!((nalu.raw, raw_bytes), (&[0x09, 0x10][..], 3));
		assert!(next_nalu(&mut stream, usize::MAX).is_err());
		assert!(next_nalu(&mut stream, usize::MAX).unwrap().is_none());
	}

	/// A 320x240 Main profile SPS at level 3, with MaxFrameNum 16.
	fn progressive_sps() -> Sps {
		kodecs_h264::SpsBuilder::new(Profile::Main, kodecs_h264::Level::L3)
			.resolution(320, 240)
			.build()
			.unwrap()
	}

	/// The field order counts of a non-IDR frame after `tracker`, once `edit` has changed its header.
	fn order_count(
		tracker: PocTracker,
		sps: &Sps,
		reference: bool,
		edit: impl FnOnce(&mut SliceHeader),
	) -> Result<[i64; 2], kodecs_h264::Error> {
		let nal = NaluHeader {
			ref_idc: u8::from(reference),
			type_: NaluType::Slice,
		};
		let pps = kodecs_h264::PpsBuilder::new(sps).build().unwrap();
		let mut header = kodecs_h264::SliceHeaderBuilder::new(sps, &pps, SliceType::P)
			.build(nal)
			.unwrap();
		edit(&mut header);
		let (poc, _) = tracker.derive(nal, &header, sps)?;
		assert_eq!(
			poc.pic_order_cnt,
			poc.top_field_order_cnt.min(poc.bottom_field_order_cnt)
		);
		Ok([poc.top_field_order_cnt, poc.bottom_field_order_cnt])
	}

	/// A reference frame of `pic_order_cnt_type` 0 with `lsb` after `tracker`, with
	/// MaxPicOrderCntLsb 256.
	fn type0_poc(tracker: PocTracker, lsb: u32) -> Result<i64, kodecs_h264::Error> {
		let mut sps = progressive_sps();
		sps.pic_order_cnt = PicOrderCnt::Lsb { log2_max_lsb: 8 };
		order_count(tracker, &sps, true, |header| header.pic_order_cnt_lsb = lsb).map(|[top, _]| top)
	}

	/// The state after a reference picture at `msb` and `lsb`.
	fn prev_ref(msb: i32, lsb: i32) -> PocTracker {
		PocTracker::seeded_h264(0, 0, msb.into(), lsb.into(), 0, false)
	}

	/// 8.2.1.1: the lsb wrapping either way moves the msb a whole cycle, and an
	/// order count pushed past the `i32` range fails the picture instead of
	/// overflowing.
	#[test]
	fn the_picture_order_count_wraps_and_never_overflows() {
		assert_eq!(type0_poc(prev_ref(0, 250), 2).unwrap(), 256 + 2);
		assert_eq!(type0_poc(prev_ref(512, 2), 250).unwrap(), 256 + 250);
		assert!(type0_poc(prev_ref(i32::MAX - 255, 250), 2).is_err());
		assert!(type0_poc(prev_ref(i32::MIN, 2), 250).is_err());
		assert!(type0_poc(prev_ref(i32::MAX - 100, 100), 200).is_err());

		// After a memory_management_control_operation 5 the previous lsb is a
		// top field order count, any `i32`, which the lsb comparison takes too.
		let after_mmco5 = PocTracker::seeded_h264(0, 0, 0, 0, i32::MIN.into(), true);
		assert_eq!(type0_poc(after_mmco5, 2).unwrap(), -256 + 2);
	}

	/// 8.2.1.3: FrameNumOffset grows by MaxFrameNum each time frame_num wraps, and an order count
	/// it pushes out of range fails the picture instead of overflowing.
	#[test]
	fn the_frame_num_offset_never_overflows() {
		let mut sps = progressive_sps();
		sps.pic_order_cnt = PicOrderCnt::Decode;
		let count = |offset| {
			let tracker = PocTracker::seeded_h264(5, offset, 0, 0, 0, false);
			order_count(tracker, &sps, true, |header| header.frame_num = 1).map(|[top, _]| top)
		};
		// MaxFrameNum is 16, so the wrap adds 16 to the offset.
		assert_eq!(count(0).unwrap(), 2 * (16 + 1));
		assert!(count(i64::from(u32::MAX) - 3).is_err());
		assert!(count(i64::MAX - 3).is_err());
		// The offset fits but twice the absolute frame number does not.
		assert!(count(i64::from(i32::MAX) / 2).is_err());
	}

	/// 8.2.1.3: only the final order count must fit, so a non-reference picture
	/// one past where a reference picture overflows still decodes.
	#[test]
	fn the_type2_order_count_is_checked_whole() {
		let mut sps = progressive_sps();
		sps.pic_order_cnt = PicOrderCnt::Decode;
		let count = |reference| {
			// The wrap from frame_num 5 to 1 makes the absolute frame number 2^30.
			let tracker = PocTracker::seeded_h264(5, (1 << 30) - 17, 0, 0, 0, false);
			order_count(tracker, &sps, reference, |header| header.frame_num = 1).map(|[top, _]| top)
		};
		assert_eq!(count(false).unwrap(), i64::from(i32::MAX));
		assert!(count(true).is_err());
	}

	/// 8.2.1.2: only the final bottom field order count must fit, not the sum
	/// on the way to it.
	#[test]
	fn the_type1_bottom_field_is_checked_whole() {
		let mut sps = progressive_sps();
		sps.pic_order_cnt = PicOrderCnt::Cycle {
			delta_always_zero: false,
			offset_for_non_ref_pic: 0,
			offset_for_top_to_bottom_field: i32::MAX,
			offset_for_ref_frame: Vec::new(),
		};
		let bottom = |deltas| {
			order_count(prev_ref(0, 0), &sps, true, |header| header.delta_pic_order_cnt = deltas)
				.map(|[_, bottom]| bottom)
		};
		assert_eq!(bottom([2, -i32::MAX]).unwrap(), 2);
		assert!(bottom([2, 0]).is_err());
	}

	#[test]
	fn rejects_nonzero_crop_origins() {
		for (left, top) in [(2, 0), (0, 2)] {
			let mut sps = progressive_sps();
			sps.crop = Some(kodecs_h264::Crop {
				left,
				right: 0,
				top,
				bottom: 0,
			});
			assert!(h264_format(&sps).unwrap_err().to_string().contains("left and top"));
		}
	}

	#[test]
	fn crop_only_updates_change_sequence_identity() {
		let original = h264_format(&progressive_sps()).unwrap();
		for (right, bottom, expected) in [(2, 0, (318, 240)), (0, 2, (320, 238))] {
			let mut sps = progressive_sps();
			sps.crop = Some(kodecs_h264::Crop {
				left: 0,
				right,
				top: 0,
				bottom,
			});
			let cropped = h264_format(&sps).unwrap();
			assert_eq!(original.coded, cropped.coded);
			assert_eq!(cropped.visible, expected);
			assert_ne!(original, cropped);
		}
	}

	/// Encoder settings shared by the tests that need a stream rather than a
	/// particular picture.
	fn encoder_config(width: u32, height: u32) -> crate::encode::Config {
		crate::encode::Config {
			device: Some(crate::testing::device()),
			..crate::testing::encode_config(width, height, 2_000_000, 30)
		}
	}

	/// An H.264 decoder configuration for the node under test.
	fn config() -> Config {
		Config {
			device: Some(crate::testing::device()),
			..Config::new()
		}
	}

	/// Exported pictures the caller still holds never share a surface.
	///
	/// The invariant `export` exists to keep: a held surface stays out of the
	/// pool, because recycling it would have a later picture decoded over pixels
	/// the caller still holds a descriptor for. Two pictures coming
	/// back with the same modifier and layout is expected; two coming back on
	/// the same allocation is the bug. The modifier itself is hardware policy,
	/// so it is printed rather than asserted.
	#[test]
	#[ignore = "requires a VA-API render node"]
	fn exported_pictures_do_not_share_a_surface() {
		let (width, height) = (320u32, 240u32);
		let mut encoder = crate::encode::Encoder::new(encoder_config(width, height)).expect("no VA-API H.264 encoder");
		let mut decoder = Decoder::new(config()).expect("no VA-API H.264 decoder");

		let mut exported = Vec::new();
		for step in 0..8 {
			let unit = encoder
				.encode_nv12(&nv12_frame(width, height, step), step == 0)
				.expect("encode a picture")
				.data;
			exported.extend(decoder.decode_exported(&unit, step as u64).expect("decode a picture"));
		}
		exported.extend(decoder.flush_exported().expect("flush the decoder"));
		assert!(!exported.is_empty(), "the decoder produced no pictures");

		let first = &exported[0];
		eprintln!(
			"exported {} pictures: {}x{} fourcc {:#x} modifier {:#x}",
			exported.len(),
			first.width,
			first.height,
			first.descriptor.fourcc,
			first.descriptor.objects[0].drm_format_modifier
		);

		let mut seen = Vec::new();
		for (index, frame) in exported.iter().enumerate() {
			assert_eq!((frame.width, frame.height), (width, height));
			assert_eq!(frame.descriptor.fourcc, VA_FOURCC_NV12);
			assert_eq!(frame.descriptor.objects.len(), 1, "a composed export is one object");
			assert_eq!(frame.descriptor.layers[0].num_planes, 2, "NV12 is two planes");

			// Two live descriptors for one allocation would mean the pool handed
			// a held surface back out. The inode behind a DMA-BUF names the
			// buffer, and is what identifies one allocation from another.
			let inode = inode(&frame.descriptor.objects[0].fd);
			assert!(
				!seen.contains(&inode),
				"picture {index} was decoded into an allocation an earlier one still holds"
			);
			seen.push(inode);
		}
	}

	/// An access unit that does not decode is a decode error, not an export
	/// one, so a caller does not read a corrupt stream as a driver that cannot
	/// export.
	#[test]
	#[ignore = "requires a VA-API render node"]
	fn a_decode_failure_is_not_an_export_failure() {
		let mut decoder = Decoder::new(config()).expect("no VA-API H.264 decoder");
		// An IDR slice at macroblock 0, of type I, naming PPS 1, which was never sent.
		let refused = decoder
			.decode_exported(&[0, 0, 0, 1, 0x65, 0b1000_1000, 0b0101_0000], 0)
			.expect_err("a slice naming a missing PPS decodes");
		assert!(refused.kind == DecodeErrorKind::MissingReference, "{refused:?}");
	}

	/// With no node named, the decoder opens one that decodes H.264. A named
	/// node is used or refused, never swapped for another.
	#[test]
	#[ignore = "requires a VA-API render node"]
	fn the_render_node_is_found_or_named() {
		if let Err(err) = Decoder::new(Config::new()) {
			panic!("no VA-API H.264 decoder: {err:#}");
		}
		let named = Config {
			device: Some(PathBuf::from("/dev/null")),
			..Config::new()
		};
		assert!(
			Decoder::new(named).is_err(),
			"a named node that is not a render node was swapped for one that is"
		);
	}

	/// Every picture fed in comes back out, the tail only on flush.
	///
	/// A stream with B-frames holds pictures in the DPB until later ones come
	/// out ahead of them, so a stream that simply stops leaves its tail there.
	/// The first assertion keeps the test honest, since a decoder that held
	/// nothing back would satisfy the rest without a flush ever running.
	#[test]
	#[ignore = "requires a VA-API render node and FFmpeg"]
	fn flush_returns_the_pictures_the_dpb_still_holds() {
		const PICTURES: usize = 10;

		let stream = software_encode(Codec::H264, (320, 240), PICTURES, true).expect("no ffmpeg that encodes H.264");
		let mut decoder = Decoder::new(config()).expect("no VA-API H.264 decoder");

		let mut streamed = Vec::new();
		for (index, unit) in split_access_units(Codec::H264, &stream).iter().enumerate() {
			streamed.extend(decoder.decode(unit, index as u64).expect("decode a picture"));
		}
		assert!(
			streamed.len() < PICTURES,
			"the DPB held nothing back, so this test proves nothing"
		);

		let flushed = decoder.flush_frames().expect("flush the decoder");
		let mut timestamps: Vec<u64> = streamed
			.iter()
			.chain(&flushed)
			.map(|picture| picture.timestamp)
			.collect();
		timestamps.sort_unstable();
		assert_eq!(
			timestamps,
			(0..PICTURES as u64).collect::<Vec<_>>(),
			"the stream lost pictures at its end"
		);

		// The bumping process marks what it hands out, so a second flush finds
		// nothing and a caller that flushes twice never sees a picture twice.
		assert!(decoder.flush_frames().expect("flush an empty decoder").is_empty());
	}

	/// A stream coded without reordering comes out as it decodes, from this
	/// crate's H.264 encoder, libx264, and libx265.
	///
	/// The H.264 streams declare one frame buffer, which C.4.5.3 would empty
	/// only when the next picture needs it, so each picture used to come out one
	/// access unit late. They cover both ways a stream rules reordering out: this
	/// crate's encoder writes `max_num_reorder_frames` 0 in its VUI, and libx264
	/// without B-frames derives the order count from `frame_num` (type 2). H.265
	/// bumps by the SPS's reorder limit (C.5.2), which is zero.
	#[test]
	#[ignore = "requires a VA-API render node and FFmpeg"]
	fn a_stream_without_reordering_comes_out_as_it_decodes() {
		const PICTURES: usize = 10;
		let (width, height) = (320u32, 240u32);

		let mut streams = Vec::new();
		match crate::encode::Encoder::new(encoder_config(width, height)) {
			Ok(mut encoder) => {
				let units = (0..PICTURES)
					.map(|step| {
						encoder
							.encode_nv12(&nv12_frame(width, height, step as u32), step == 0)
							.expect("encode a picture")
							.data
					})
					.collect::<Vec<_>>();
				streams.push(("VA-API", Codec::H264, units));
			}
			Err(err) => panic!("open VA-API H.264 encoder: {err:#}"),
		}
		for (encoder, codec) in [("libx264", Codec::H264), ("libx265", Codec::H265)] {
			let stream = software_encode(codec, (width, height), PICTURES, false).expect("no ffmpeg that encodes it");
			streams.push((encoder, codec, split_access_units(codec, &stream)));
		}

		for (encoder, codec, units) in streams {
			let mut decoder = Decoder::new(Config { codec, ..config() }).expect("no VA-API decoder");
			for (index, unit) in units.iter().enumerate() {
				let decoded = decoder.decode(unit, index as u64).expect("decode an access unit");
				let timestamps: Vec<u64> = decoded.iter().map(|picture| picture.timestamp).collect();
				assert_eq!(
					timestamps,
					[index as u64],
					"{encoder}: access unit {index} was held back"
				);
			}
			assert!(decoder.flush_frames().expect("flush the decoder").is_empty());
		}
	}

	/// A picture the consumer has let go of is decoded into again rather than
	/// replaced by a new allocation, and the recycled surfaces still carry the
	/// right pictures.
	///
	/// Each picture is read back and dropped before the next access unit goes
	/// in, the way a renderer that draws a picture and moves on behaves. Without
	/// recycling this allocated one surface per picture.
	#[test]
	#[ignore = "requires a VA-API render node"]
	fn a_dropped_export_is_decoded_into_again() {
		const PICTURES: u32 = 60;
		let (width, height) = (320u32, 240u32);
		let mut encoder = crate::encode::Encoder::new(encoder_config(width, height)).expect("no VA-API H.264 encoder");
		let mut exporting = Decoder::new(config()).expect("no VA-API H.264 decoder");
		let mut downloading = Decoder::new(config()).expect("a second decoder");

		let mut compared = 0;
		for step in 0..PICTURES {
			let unit = encoder
				.encode_nv12(&nv12_frame(width, height, step), step == 0)
				.expect("encode a picture")
				.data;
			let exported = exporting
				.decode_exported(&unit, step as u64)
				.expect("decode to a descriptor");
			let downloaded = downloading.decode(&unit, step as u64).expect("decode to client memory");
			assert_eq!(exported.len(), downloaded.len(), "the two decoders disagreed");
			for (gpu, cpu) in exported.iter().zip(&downloaded) {
				let read_back = gpu.download().expect("read the exported surface back");
				assert!(read_back.data == cpu.data, "picture {} came back wrong", gpu.timestamp);
				compared += 1;
			}
		}
		assert!(compared > 0, "the decoder produced no pictures");

		let pool = &exporting.sequence().expect("a sequence").pool;
		let allocated = pool.allocated.get();
		eprintln!("{allocated} surfaces allocated for {PICTURES} exported pictures");
		assert!(
			allocated <= pool.free.capacity,
			"{allocated} surfaces for {PICTURES} pictures; a full DPB and the picture in flight need {}",
			pool.free.capacity
		);
	}

	/// A consumer that holds many pictures and then lets them all go leaves at
	/// most the pool's capacity behind, and the next pictures reuse those.
	#[test]
	#[ignore = "requires a VA-API render node"]
	fn the_pool_keeps_a_bounded_number_of_free_surfaces() {
		const HELD: u32 = 40;
		let (width, height) = (320u32, 240u32);
		let mut encoder = crate::encode::Encoder::new(encoder_config(width, height)).expect("no VA-API H.264 encoder");
		let mut decoder = Decoder::new(config()).expect("no VA-API H.264 decoder");

		let mut step = 0;
		let mut decode = |decoder: &mut Decoder| {
			let unit = encoder
				.encode_nv12(&nv12_frame(width, height, step), step == 0)
				.expect("encode a picture")
				.data;
			step += 1;
			decoder.decode_exported(&unit, step as u64).expect("decode a picture")
		};

		let mut held = Vec::new();
		for _ in 0..HELD {
			held.extend(decode(&mut decoder));
		}
		let pool = &decoder.sequence().expect("a sequence").pool;
		let allocated = pool.allocated.get();
		assert!(
			allocated >= held.len(),
			"{} pictures held on {allocated} surfaces",
			held.len()
		);

		drop(held);
		let free = pool.free.surfaces.lock().unwrap().len();
		assert!(
			free <= pool.free.capacity,
			"{free} surfaces left free, more than the capacity of {}",
			pool.free.capacity
		);

		for _ in 0..10 {
			drop(decode(&mut decoder));
		}
		let pool = &decoder.sequence().expect("a sequence").pool;
		assert_eq!(
			pool.allocated.get(),
			allocated,
			"pictures after the release did not reuse the free surfaces"
		);
	}

	/// An exported picture crosses threads, which is the point of handing one to
	/// a renderer: the decoder runs on its own thread and the frame outlives it.
	/// [`Decoder`] is neither [`Send`] nor [`Sync`], so this pins that the export
	/// does not inherit that.
	const _: () = {
		const fn assert_send_sync<T: Send + Sync>() {}
		assert_send_sync::<ExportedFrame>();
	};

	/// An exported picture reads back to the same pixels the ordinary path
	/// downloads.
	///
	/// The invariant that lets a GPU-resident frame keep a CPU fallback: the
	/// surface travels with the descriptor, so `vaDeriveImage` still
	/// reaches the picture the descriptor points at. One stream through two
	/// decoders, so both sides see the same pictures in the same order and the
	/// comparison is exact rather than approximate.
	#[test]
	#[ignore = "requires a VA-API render node"]
	fn an_exported_picture_downloads_to_the_same_pixels() {
		let (width, height) = (320u32, 240u32);
		let mut encoder = crate::encode::Encoder::new(encoder_config(width, height)).expect("no VA-API H.264 encoder");
		let mut exporting = Decoder::new(config()).expect("no VA-API H.264 decoder");
		let mut downloading = Decoder::new(config()).expect("a second decoder");

		let mut exported = Vec::new();
		let mut downloaded = Vec::new();
		for step in 0..8 {
			let unit = encoder
				.encode_nv12(&nv12_frame(width, height, step), step == 0)
				.expect("encode a picture")
				.data;
			exported.extend(
				exporting
					.decode_exported(&unit, step as u64)
					.expect("decode to a descriptor"),
			);
			downloaded.extend(downloading.decode(&unit, step as u64).expect("decode to client memory"));
		}
		exported.extend(exporting.flush_exported().expect("flush the exporting decoder"));
		downloaded.extend(downloading.flush_frames().expect("flush the downloading decoder"));

		assert!(!exported.is_empty(), "the decoder produced no pictures");
		assert_eq!(exported.len(), downloaded.len(), "the two decoders disagreed");

		for (index, (gpu, cpu)) in exported.iter().zip(&downloaded).enumerate() {
			let read_back = gpu.download().expect("read the exported surface back");
			assert_eq!(read_back.timestamp, cpu.timestamp, "picture {index} lost its timestamp");
			assert_eq!((read_back.width, read_back.height), (cpu.width, cpu.height));
			assert!(
				read_back.data == cpu.data,
				"picture {index} read back differently than it downloaded"
			);
		}
	}

	/// Every picture matches what ffmpeg's software decoder makes of the same
	/// stream, bit for bit, in either codec.
	///
	/// The test that says this is a decoder rather than plumbing. The streams
	/// are coded with B-frames and three reference frames, so matching the
	/// reference means the reference lists, the picture order counts, and the
	/// DPB bumping are all right, not just the surfaces. The second size crops
	/// on the right and bottom. Half the pictures are taken as descriptors and
	/// downloaded after, so both ways out are checked.
	#[test]
	#[ignore = "requires a VA-API render node and FFmpeg"]
	fn decoded_pictures_match_a_software_decoder() {
		const PICTURES: usize = 30;

		for codec in [Codec::H264, Codec::H265] {
			for (width, height) in [(320u32, 240u32), (852, 478)] {
				let Some(stream) = software_encode(codec, (width, height), PICTURES, true) else {
					panic!("no ffmpeg that encodes {codec:?}");
				};
				let reference = ffmpeg_decode(codec, &stream);

				let picture_len = (width * height * 3 / 2) as usize;
				assert_eq!(
					reference.len(),
					PICTURES * picture_len,
					"ffmpeg decoded a different count"
				);

				let Ok(mut decoder) = Decoder::new(Config { codec, ..config() }) else {
					panic!("no VA-API {codec:?} decoder");
				};

				let units = split_access_units(codec, &stream);
				let mut decoded = Vec::new();
				for (index, unit) in units.iter().enumerate() {
					if index % 2 == 0 {
						decoded.extend(decoder.decode(unit, index as u64).expect("decode an access unit"));
					} else {
						for exported in decoder
							.decode_exported(unit, index as u64)
							.expect("decode an access unit")
						{
							decoded.push(exported.download().expect("download an exported picture"));
						}
					}
				}
				decoded.extend(decoder.flush_frames().expect("flush the decoder"));
				assert_eq!(decoded.len(), PICTURES, "{codec:?} lost or invented pictures");

				let mut timestamps: Vec<u64> = decoded.iter().map(|picture| picture.timestamp).collect();
				assert!(
					timestamps.windows(2).any(|pair| pair[0] > pair[1]),
					"the {codec:?} stream came out in decode order, so nothing here tests reordering"
				);
				timestamps.sort_unstable();
				assert_eq!(
					timestamps,
					(0..PICTURES as u64).collect::<Vec<_>>(),
					"a {codec:?} picture's timestamp did not survive reordering"
				);

				for (index, picture) in decoded.iter().enumerate() {
					assert_eq!((picture.width, picture.height), (width, height));
					assert!(
						picture.data == reference[index * picture_len..][..picture_len],
						"{codec:?} picture {index} of {PICTURES} at {width}x{height} differs from the software decoder"
					);
				}
			}
		}
	}

	/// The H.264 coding tools a software encoder reaches for beyond the Main
	/// profile defaults decode exactly as a software decoder does them: scaling
	/// matrices, several slices a picture, explicit weighted prediction in P and
	/// B slices over a fade, and a strict B-pyramid's reordered references.
	#[test]
	#[ignore = "requires a VA-API render node and FFmpeg"]
	fn h264_coding_tools_match_a_software_decoder() {
		const PICTURES: usize = 40;
		let (width, height) = (852u32, 478u32);
		let source = format!("testsrc2=size={width}x{height}:rate=30,fade=in:0:20,fade=out:25:15");
		let pictures = PICTURES.to_string();
		#[rustfmt::skip]
		let stream = ffmpeg(&[
			"-f", "lavfi", "-i", &source, "-frames:v", &pictures, "-pix_fmt", "yuv420p",
			"-c:v", "libx264", "-profile:v", "high", "-bf", "3", "-refs", "4", "-g", "20",
			"-x264-params", "slices=3:weightp=2:weightb=1:cqm=jvt:b-pyramid=strict:log-level=error",
			"-f", "h264", "-",
		])
		.expect("no ffmpeg that encodes H.264");
		let reference = ffmpeg_decode(Codec::H264, &stream);
		let picture_len = (width * height * 3 / 2) as usize;
		assert_eq!(
			reference.len(),
			PICTURES * picture_len,
			"ffmpeg decoded a different count"
		);

		let mut decoder = Decoder::new(config()).expect("no VA-API H.264 decoder");
		let mut decoded = Vec::new();
		for (index, unit) in split_access_units(Codec::H264, &stream).iter().enumerate() {
			decoded.extend(decoder.decode(unit, index as u64).expect("decode an access unit"));
		}
		decoded.extend(decoder.flush_frames().expect("flush the decoder"));
		assert_eq!(decoded.len(), PICTURES, "lost or invented pictures");
		for (index, picture) in decoded.iter().enumerate() {
			assert!(
				picture.data == reference[index * picture_len..][..picture_len],
				"picture {index} differs from the software decoder"
			);
		}
	}

	/// A 4K H.265 stream coded with wavefronts, as x265 codes by default, signals
	/// an entry point per CTB row: 33 at 64-pixel CTBs, past what a fixed array
	/// of 32 held.
	#[test]
	#[ignore = "requires a VA-API render node and FFmpeg"]
	fn a_4k_h265_wavefront_stream_decodes() {
		const PICTURES: usize = 2;
		let size = (3840, 2160);

		let stream = software_encode(Codec::H265, size, PICTURES, false).expect("no ffmpeg that encodes H.265");
		let mut decoder = Decoder::new(Config {
			codec: Codec::H265,
			..config()
		})
		.expect("no VA-API H.265 decoder");

		let mut decoded = Vec::new();
		for (index, unit) in split_access_units(Codec::H265, &stream).iter().enumerate() {
			decoded.extend(decoder.decode(unit, index as u64).expect("decode an access unit"));
		}
		decoded.extend(decoder.flush_frames().expect("flush the decoder"));
		assert_eq!(decoded.len(), PICTURES);
		assert!(decoded.iter().all(|picture| (picture.width, picture.height) == size));
	}

	/// A second sequence at another size decodes at that size, and the first
	/// sequence's tail comes out ahead of it.
	///
	/// An SPS that changes the coded size rebuilds the VA context and the
	/// surface pool, and everything decoded against the old one is let out
	/// first so no picture is read back at the wrong size.
	#[test]
	#[ignore = "requires a VA-API render node and FFmpeg"]
	fn a_new_sequence_decodes_at_its_own_size() {
		const PER_SEQUENCE: usize = 6;
		let sizes = [(320u32, 240u32), (192u32, 144u32)];

		for codec in [Codec::H264, Codec::H265] {
			let mut stream = Vec::new();
			for &size in &sizes {
				stream.extend(software_encode(codec, size, PER_SEQUENCE, true).expect("no ffmpeg that encodes it"));
			}
			let mut decoder = Decoder::new(Config { codec, ..config() }).expect("no VA-API decoder");

			let mut decoded = Vec::new();
			let units = split_access_units(codec, &stream);
			for (index, unit) in units.iter().enumerate() {
				decoded.extend(decoder.decode(unit, index as u64).expect("decode an access unit"));
			}
			decoded.extend(decoder.flush_frames().expect("flush the decoder"));

			let expected: Vec<(u32, u32)> = sizes
				.iter()
				.flat_map(|&size| std::iter::repeat_n(size, PER_SEQUENCE))
				.collect();
			let actual: Vec<(u32, u32)> = decoded.iter().map(|picture| (picture.width, picture.height)).collect();
			assert_eq!(
				actual, expected,
				"{codec:?}: a picture came out at the wrong size or out of order"
			);

			for picture in &decoded {
				let expected_len = (picture.width * picture.height * 3 / 2) as usize;
				assert_eq!(
					picture.data.len(),
					expected_len,
					"a picture was read back at the wrong size"
				);
			}
		}
	}

	#[test]
	#[ignore = "requires a VA-API H.264 decoder, and ffmpeg with libx264"]
	fn a_refused_sequence_resumes_once_sent_again() {
		let (width, height) = (320u32, 240u32);
		let stream = software_encode(Codec::H264, (width, height), 4, false).expect("no ffmpeg that encodes H.264");
		let units = split_access_units(Codec::H264, &stream);
		let source = format!("testsrc2=size={width}x{height}:rate=30");
		#[rustfmt::skip]
		let high422 = ffmpeg(&[
			"-f", "lavfi", "-i", &source, "-frames:v", "1", "-pix_fmt", "yuv422p",
			"-c:v", "libx264", "-profile:v", "high422", "-f", "h264", "-",
		])
		.expect("no ffmpeg that encodes H.264 4:2:2");

		let mut decoder = Decoder::new(config()).expect("no VA-API H.264 decoder");
		decoder.decode(&units[0], 0).expect("decode the IDR");
		let refused = decoder.decode(&high422, 1).expect_err("a 4:2:2 slice decodes");
		assert!(format!("{refused:#}").contains("SPS 0: unsupported"), "{refused:#}");

		// The 4:2:2 SPS and PPS replaced the 4:2:0 ones of their ids, so the next 4:2:0 slice
		// fails to parse against them rather than decoding against the wrong sequence.
		let stale = decoder
			.decode(&units[1], 2)
			.expect_err("a slice decoded against a replaced SPS");
		assert!(format!("{stale:#}").contains("Slice"), "{stale:#}");

		// Sending the 4:2:0 sequence again resumes decoding.
		decoder.decode(&units[0], 3).expect("decode the resent IDR");
	}

	/// kodecs-h264 parses interlaced and high bit depth sequences, whose slices the decoder
	/// still refuses.
	#[test]
	#[ignore = "requires a VA-API H.264 decoder, and ffmpeg with libx264"]
	fn sequences_outside_the_scope_are_refused() {
		let source = "testsrc2=size=320x240:rate=30";
		#[rustfmt::skip]
		let streams = [
			&["-flags", "+ildct+ilme", "-x264-params", "interlaced=1", "-pix_fmt", "yuv420p"][..],
			&["-pix_fmt", "yuv420p10le", "-profile:v", "high10"][..],
		];
		for args in streams {
			let mut command = vec!["-f", "lavfi", "-i", source, "-frames:v", "2", "-c:v", "libx264"];
			command.extend_from_slice(args);
			command.extend_from_slice(&["-f", "h264", "-"]);
			let stream = ffmpeg(&command).expect("no ffmpeg that encodes H.264");
			let mut decoder = Decoder::new(config()).expect("no VA-API H.264 decoder");
			let refused = decoder.decode(&stream, 0).expect_err("decoded out of scope");
			assert_eq!(refused.kind, DecodeErrorKind::Unsupported);
			assert!(format!("{refused:#}").contains("SPS 0: unsupported"), "{refused:#}");
		}
	}

	/// A 4:4:4 SPS reads a PPS's scaling lists differently, so the parser keeps the PPS for the
	/// sequence the stream comes back to without sending that PPS again.
	#[test]
	#[ignore = "requires a VA-API H.264 decoder, and ffmpeg with libx264"]
	fn a_pps_outlasts_a_sequence_that_cant_read_it() {
		let annex_b = |nals: &[&[u8]]| {
			nals.iter()
				.flat_map(|nal| [&[0, 0, 0, 1][..], nal].concat())
				.collect::<Vec<u8>>()
		};
		let nals = |stream: &[u8]| {
			let mut rest = stream;
			let mut nals = Vec::new();
			while let Some(nal) = kodecs_h264::split_annex_b(&mut rest, usize::MAX).unwrap() {
				nals.push((Nalu::new(nal, usize::MAX).unwrap().header.type_, nal.to_vec()));
			}
			nals
		};
		let of = |nals: &[(NaluType, Vec<u8>)], type_| -> Vec<Vec<u8>> {
			nals.iter()
				.filter(|(t, _)| *t == type_)
				.map(|(_, nal)| nal.clone())
				.collect()
		};

		// x264 codes 4:2:0 in High profile, with the 8x8 transform, and 4:4:4 in High 4:4:4.
		let encode = |pix_fmt| {
			let source = "testsrc2=size=320x240:rate=30";
			#[rustfmt::skip]
			let args = ["-f", "lavfi", "-i", source, "-frames:v", "1", "-c:v", "libx264", "-pix_fmt", pix_fmt, "-f", "h264", "-"];
			nals(&ffmpeg(&args).expect("no ffmpeg that encodes H.264"))
		};
		let first = encode("yuv420p");
		let (sps, pps, idr) = (
			&of(&first, NaluType::Sps)[0],
			&of(&first, NaluType::Pps)[0],
			of(&first, NaluType::SliceIdr),
		);
		let idr: Vec<&[u8]> = idr.iter().map(Vec::as_slice).collect();

		// The same PPS, carrying flat scaling lists, 8x8 ones included.
		let mut parser = Parser::new(usize::MAX);
		parser.parse(sps).unwrap();
		parser.parse(pps).unwrap();
		let mut scaled = Pps::clone(parser.pps(0).unwrap());
		assert!(scaled.transform_8x8_mode);
		scaled.scaling = Some(Matrix {
			lists_4x4: vec![16; 96],
			lists_8x8: vec![16; 128],
		});
		let mut scaled_pps = Vec::new();
		scaled.write(3, &mut scaled_pps).unwrap();

		let sps_444 = &of(&encode("yuv444p"), NaluType::Sps)[0];

		let mut decoder = Decoder::new(config()).expect("no VA-API H.264 decoder");
		let unit = [annex_b(&[sps]), scaled_pps, annex_b(&idr)].concat();
		decoder.decode(&unit, 0).expect("decode the IDR");
		// A lone SPS holds no picture to refuse.
		decoder.decode(&annex_b(&[sps_444]), 1).expect("take the 4:4:4 SPS");
		let refused = decoder
			.decode(&annex_b(&idr), 2)
			.expect_err("decoded against the 4:4:4 SPS");
		assert!(format!("{refused:#}").contains("missing parameter set"), "{refused:#}");
		// The refused IDR still ends the sequence before it, whose picture is due.
		let prior = decoder.receive(&mut Vec::new()).unwrap().expect("the first IDR");
		assert_eq!(prior.timestamp, 0);
		decoder
			.decode(&[annex_b(&[sps]), annex_b(&idr)].concat(), 3)
			.expect("decode the IDR once its sequence is back");
	}

	#[test]
	#[ignore = "requires a VA-API H.264 decoder, and ffmpeg with libx264"]
	fn a_pps_without_its_sps_leaves_the_other_sets_usable() {
		let stream = software_encode(Codec::H264, (320, 240), 4, false).expect("no ffmpeg that encodes H.264");
		let units = split_access_units(Codec::H264, &stream);

		let mut decoder = Decoder::new(config()).expect("no VA-API H.264 decoder");
		let mut decoded = decoder.decode(&units[0], 0).expect("decode the IDR");
		// PPS 1 naming SPS 1, which the stream never sent: pic_parameter_set_id and
		// seq_parameter_set_id are both ue(v) 1 (`010`), then the stop bit. An extension's looks
		// the same, so it is skipped, and only a slice naming it is refused: here a P slice at
		// macroblock 0.
		decoded.extend(
			decoder
				.decode(&[0, 0, 0, 1, 0x68, 0b0100_1010], 1)
				.expect("skip a PPS naming a missing SPS"),
		);
		let refused = decoder
			.decode(&[0, 0, 0, 1, 0x01, 0b1001_1001, 0b0100_0000], 1)
			.expect_err("a slice naming the skipped PPS decodes");
		assert!(refused.kind == DecodeErrorKind::MissingReference, "{refused:?}");

		// SPS 0 and PPS 0, sent only with the IDR, still decode the rest.
		for (timestamp, unit) in (2..).zip(&units[1..]) {
			decoded.extend(
				decoder
					.decode(unit, timestamp)
					.expect("decode a picture after the skipped PPS"),
			);
		}
		decoded.extend(decoder.flush_frames().expect("flush the decoder"));
		assert_eq!(decoded.len(), units.len());
	}

	/// Runs ffmpeg with `args`, returning its standard output, or `None` when
	/// ffmpeg is missing or refused the arguments.
	fn ffmpeg(args: &[&str]) -> Option<Vec<u8>> {
		let output = Command::new("ffmpeg").arg("-v").arg("error").args(args).output().ok()?;
		if !output.status.success() {
			eprintln!("ffmpeg {args:?} failed: {}", String::from_utf8_lossy(&output.stderr));
			return None;
		}
		Some(output.stdout)
	}

	/// Encodes `pictures` of ffmpeg's test pattern at `size`, with two B-frames
	/// and three reference frames when `reorder` is set and neither otherwise,
	/// returning the Annex-B stream. `None` without ffmpeg or its encoder.
	fn software_encode(codec: Codec, (width, height): (u32, u32), pictures: usize, reorder: bool) -> Option<Vec<u8>> {
		let source = format!("testsrc2=size={width}x{height}:rate=30");
		let pictures = pictures.to_string();
		let mut args = vec![
			"-f",
			"lavfi",
			"-i",
			&source,
			"-frames:v",
			&pictures,
			"-pix_fmt",
			"yuv420p",
		];

		let x265;
		match codec {
			Codec::H264 => args.extend([
				"-c:v",
				"libx264",
				"-profile:v",
				"main",
				"-bf",
				if reorder { "2" } else { "0" },
				"-refs",
				if reorder { "3" } else { "1" },
				"-g",
				"15",
				"-f",
				"h264",
			]),
			Codec::Av1 => return None,
			Codec::H265 => {
				// x265's defaults are open GOPs, so the second keyframe is a CRA
				// picture with leading pictures that refer across it.
				x265 = if reorder {
					"bframes=2:ref=3:keyint=15:min-keyint=15:log-level=error"
				} else {
					"bframes=0:ref=1:keyint=15:min-keyint=15:log-level=error"
				};
				args.extend(["-c:v", "libx265", "-x265-params", x265, "-f", "hevc"]);
			}
		}
		args.push("-");
		ffmpeg(&args)
	}

	/// Splits an Annex-B elementary stream into access units.
	///
	/// A unit ends at the first slice of the next picture, or at a parameter
	/// set, SEI, or delimiter that comes before one.
	fn split_access_units(codec: Codec, stream: &[u8]) -> Vec<Vec<u8>> {
		let starts: Vec<usize> = (0..stream.len().saturating_sub(3))
			.filter(|&i| stream[i..i + 3] == [0, 0, 1])
			.collect();

		let mut units = Vec::new();
		let mut current: Vec<u8> = Vec::new();
		let mut current_has_picture = false;

		for (index, &start) in starts.iter().enumerate() {
			let end = starts.get(index + 1).copied().unwrap_or(stream.len());
			let nal = &stream[start + 3..end];
			// The first bit after the NAL header is first_mb_in_slice == 0 for
			// H.264 and first_slice_segment_in_pic_flag for H.265: either way, set
			// on the first slice of a picture.
			let (is_slice, starts_picture, starts_unit) = match codec {
				Codec::Av1 => unreachable!("Annex B only"),
				Codec::H264 => {
					let nal_type = nal[0] & 0x1f;
					let is_slice = (1..=5).contains(&nal_type);
					(is_slice, is_slice && nal[1] & 0x80 != 0, matches!(nal_type, 6..=9))
				}
				Codec::H265 => {
					let nal_type = (nal[0] >> 1) & 0x3f;
					let is_slice = nal_type <= 31;
					(
						is_slice,
						is_slice && nal[2] & 0x80 != 0,
						matches!(nal_type, 32..=35 | 39),
					)
				}
			};

			if current_has_picture && (starts_picture || starts_unit) {
				units.push(std::mem::take(&mut current));
				current_has_picture = false;
			}

			current.extend_from_slice(&stream[start..end]);
			current_has_picture |= is_slice;
		}

		if !current.is_empty() {
			units.push(current);
		}
		units
	}
}
