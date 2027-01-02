//! The NVDEC decoder object behind a stream.

use core::ffi::{c_int, c_short, c_uint, c_ulong};
use std::{
	ptr,
	sync::{
		Arc,
		atomic::{AtomicBool, Ordering},
	},
};

use super::{Codec, Error, ulong};
use crate::{
	cuda::{self, Buffers, Device, EventPool, PendingCopy, Size, Stream, check},
	cuvid,
	sys::{
		cuviddec::{
			CUVIDDECODECREATEINFO, CUVIDPICPARAMS, CUVIDPROCPARAMS, CUVIDRECONFIGUREDECODERINFO, CUvideodecoder,
			cudaVideoChromaFormat, cudaVideoCreateFlags, cudaVideoDeinterlaceMode, cudaVideoSurfaceFormat,
		},
		nvcuvid::CUVIDPARSERDISPINFO,
	},
};

/// What a hardware decoder is created for and cannot change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Mode {
	pub codec: Codec,
	pub deinterlace: cudaVideoDeinterlaceMode,
}

/// The pictures a hardware decoder is configured for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Geometry {
	/// The size the bitstream codes.
	pub coded: Size,
	/// The part to display.
	pub crop: Rect,
	/// The whole output surface that part is scaled to.
	target: Size,
}

/// A rectangle as the driver takes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Rect {
	pub left: c_short,
	pub top: c_short,
	pub right: c_short,
	pub bottom: c_short,
}

impl Geometry {
	/// Without a scale, discard the odd last row and column that NV12 cannot hold.
	pub(super) fn new(coded: Size, crop: [c_int; 4], scale: Option<Size>) -> Result<Self, Error> {
		let ([left, top, right, bottom], width, height) =
			crate::api::geometry(coded.width, coded.height, crop, scale.map(|s| (s.width, s.height)))
				.ok_or_else(|| Error::Unsupported(format!("a display area of {crop:?} in a {coded} picture")))?;
		Ok(Self {
			coded,
			crop: Rect {
				left,
				top,
				right,
				bottom,
			},
			target: Size::new(width, height),
		})
	}

	pub(super) fn output(self) -> Size {
		self.target
	}
}

/// Reject an impossible scale at open, even before the parser knows the crop.
pub(super) fn check_scale(size: Size) -> Result<(), cuda::Error> {
	size.check_nv12()?;
	if size.width > i16::MAX as u32 || size.height > i16::MAX as u32 {
		return Err(cuda::Error::Invalid(format!("NVDEC cannot scale to {size}")));
	}
	Ok(())
}

/// An NVDEC decoder object and the copies out of it.
pub(super) struct Hardware {
	object: Arc<Object>,
	pub mode: Mode,
	/// The largest coded picture it can be reconfigured for.
	pub(super) max: Size,
	/// The decode surfaces it was created with, which the parser cycles through.
	pub surfaces: c_int,
	/// The copies not known to be done, oldest first, with the decode surface each one reads. Each
	/// keeps an output surface mapped.
	pending: Vec<(usize, Arc<PendingCopy>)>,
	/// Pre-allocated events recycled across the `queue_depth` in-flight copy slots.
	events: EventPool,
	/// The most copies in flight.
	queue_depth: usize,
}

/// The driver's decoder, destroyed once nothing maps a surface of it. A surface leaked with a copy
/// that failed leaks it too.
struct Object {
	api: &'static cuvid::Api,
	device: Arc<dyn Device>,
	raw: CUvideodecoder,
	/// A copy or unmap can fail on the thread that received the picture. Even other decode
	/// surfaces must stop using this decoder as soon as that happens.
	retired: Arc<AtomicBool>,
}

// SAFETY: a decoder object belongs to its CUDA context, not to a thread, and every call on it binds
// that context first. Only the parser is confined to a thread.
unsafe impl Send for Object {}
// SAFETY: the owner of the [`Hardware`] makes every call but the unmaps, which the driver takes from
// any thread.
unsafe impl Sync for Object {}

impl Drop for Object {
	fn drop(&mut self) {
		if self.retired.load(Ordering::Acquire) {
			// A failed unmap or event wait leaves the driver owning the decoder and its
			// mapped surface. Destroying it here would race that work.
			return;
		}
		if self.device.bind().is_ok() {
			// SAFETY: the decoder is live, with nothing mapped, and nothing uses it again.
			unsafe { (self.api.destroy_decoder)(self.raw) };
		}
	}
}

impl Hardware {
	/// Create a decoder for `geometry`, with room to be reconfigured for pictures up to `max`.
	pub(super) fn new(
		api: &'static cuvid::Api,
		device: &Arc<dyn Device>,
		mode: Mode,
		geometry: Geometry,
		max: Size,
		surfaces: c_int,
		queue_depth: usize,
	) -> Result<Self, cuda::Error> {
		let Geometry { coded, crop, target } = geometry;
		let mut info = CUVIDDECODECREATEINFO {
			ulWidth: ulong(coded.width),
			ulHeight: ulong(coded.height),
			ulNumDecodeSurfaces: surfaces as c_ulong,
			CodecType: mode.codec.raw(),
			ChromaFormat: cudaVideoChromaFormat::cudaVideoChromaFormat_420,
			ulCreationFlags: ulong(cudaVideoCreateFlags::cudaVideoCreate_PreferCUVID.0),
			bitDepthMinus8: 0,
			ulMaxWidth: ulong(max.width),
			ulMaxHeight: ulong(max.height),
			OutputFormat: cudaVideoSurfaceFormat::cudaVideoSurfaceFormat_NV12,
			DeinterlaceMode: mode.deinterlace,
			ulTargetWidth: ulong(target.width),
			ulTargetHeight: ulong(target.height),
			// Keep one output surface available for decode while up to
			// `queue_depth` mapped copies are still in flight.
			ulNumOutputSurfaces: c_ulong::try_from(queue_depth + 1).expect("bounded queue depth fits C unsigned long"),
			..Default::default()
		};
		info.display_area.left = crop.left;
		info.display_area.top = crop.top;
		info.display_area.right = crop.right;
		info.display_area.bottom = crop.bottom;
		info.target_rect.right = target.width as i16;
		info.target_rect.bottom = target.height as i16;

		// Pre-allocate one event per queue slot before creating the decoder so partial setup
		// failures release earlier events cleanly without creating an NVDEC object.
		let events = EventPool::new(device, queue_depth)?;
		device.bind()?;
		let mut raw = ptr::null_mut();
		// SAFETY: `info` is initialized and the context is current.
		check("cuvidCreateDecoder", unsafe {
			(api.create_decoder)(&mut raw, &mut info)
		})?;
		if raw.is_null() {
			return Err(cuda::Error::Invalid("cuvidCreateDecoder returned a null handle".into()));
		}
		Ok(Self {
			object: Arc::new(Object {
				api,
				device: device.clone(),
				raw,
				retired: Arc::default(),
			}),
			mode,
			max,
			surfaces,
			pending: Vec::with_capacity(queue_depth),
			events,
			queue_depth,
		})
	}

	pub(super) fn is_retired(&self) -> bool {
		self.object.retired.load(Ordering::Acquire)
	}

	pub(super) fn check_usable(&self) -> Result<(), cuda::Error> {
		if self.is_retired() {
			return Err(cuda::Error::Invalid(
				"the decoder has a permanently mapped surface".into(),
			));
		}
		Ok(())
	}

	/// Whether [`Self::reconfigure`] can fit it to a stream.
	pub(super) fn fits(
		&self,
		device: &dyn Device,
		mode: Mode,
		coded: Size,
		surfaces: c_int,
		queue_depth: usize,
	) -> bool {
		self.object.device.context() == device.context()
			&& self.mode == mode
			&& self.queue_depth == queue_depth
			&& self.surfaces >= surfaces
			&& coded.width <= self.max.width
			&& coded.height <= self.max.height
	}

	/// Decode pictures of another `geometry`, which [`Self::fits`] accepted, from here on.
	///
	/// # Safety
	///
	/// The context must be current, and the parser in its sequence callback.
	pub(super) unsafe fn reconfigure(&mut self, geometry: Geometry) -> Result<(), cuda::Error> {
		self.drain()?;
		let Geometry { coded, crop, target } = geometry;
		let mut info = CUVIDRECONFIGUREDECODERINFO {
			ulWidth: coded.width,
			ulHeight: coded.height,
			ulTargetWidth: target.width,
			ulTargetHeight: target.height,
			ulNumDecodeSurfaces: self.surfaces as c_uint,
			..Default::default()
		};
		info.display_area.left = crop.left;
		info.display_area.top = crop.top;
		info.display_area.right = crop.right;
		info.display_area.bottom = crop.bottom;
		info.target_rect.right = target.width as i16;
		info.target_rect.bottom = target.height as i16;
		// SAFETY: the decoder is live with nothing mapped, and the caller vouches for the rest.
		check("cuvidReconfigureDecoder", unsafe {
			(self.object.api.reconfigure_decoder)(self.object.raw, &mut info)
		})
	}

	/// Decode one picture into a surface.
	///
	/// # Safety
	///
	/// The context must be current, and `params` the parser's.
	pub(super) unsafe fn decode(&self, params: *mut CUVIDPICPARAMS) -> Result<(), cuda::Error> {
		// SAFETY: the decoder is live, and the caller vouches for the rest.
		check("cuvidDecodePicture", unsafe {
			(self.object.api.decode_picture)(self.object.raw, params)
		})
	}

	/// Queue a copy of the picture in decode surface `index` on `stream`, which its buffer waits for.
	///
	/// # Safety
	///
	/// The context must be current and own `stream`, `info` must be the parser's, and `buffers` must
	/// have the configured target size.
	pub(super) unsafe fn copy_out(
		&mut self,
		info: &CUVIDPARSERDISPINFO,
		index: usize,
		progressive: bool,
		buffers: &Buffers,
		stream: &Stream,
	) -> Result<cuda::Buffer, cuda::Error> {
		// Leave an output surface for this one, even if the caller holds on to every picture.
		self.complete_oldest(self.queue_depth - 1)?;
		let mut params = CUVIDPROCPARAMS {
			progressive_frame: progressive.into(),
			second_field: 0,
			top_field_first: info.top_field_first,
			// nvcuvid.h: -1 marks a field whose pair never came.
			unpaired_field: (info.repeat_first_field < 0).into(),
			output_stream: stream.raw().cast(),
			..Default::default()
		};
		// Output surfaces are few, so copy each picture out rather than lend it to the caller.
		let mut buffer = buffers.alloc()?;
		// Reuse a pre-allocated event from the completed slot. Any error before `record` drops
		// this lease while still idle, returning the event to the pool without leaking it.
		let event = self.events.take();
		let (mut address, mut pitch) = (0, 0);
		// SAFETY: the decoder is live, and the caller vouches for the picture, context, and stream.
		check("cuvidMapVideoFrame", unsafe {
			(self.object.api.map_video_frame)(
				self.object.raw,
				info.picture_index,
				&mut address,
				&mut pitch,
				&mut params,
			)
		})?;
		let mapped = Mapped {
			object: self.object.clone(),
			address,
		};
		// Keep the unmap guard live even when the driver gave us an invalid surface.
		cuda::Raw {
			address,
			pitch,
			size: buffers.size(),
		}
		.check()?;
		// SAFETY: the surface holds NV12 of the target size at this pitch. A refused copy never
		// runs, and otherwise the guard keeps both ends until it is done, or leaks them.
		let copy = unsafe {
			buffer.enqueue(address, pitch, stream.raw())?;
			let copy = buffer.guard(event, mapped, Some(&self.object.retired));
			copy.record(stream.raw())?;
			copy
		};
		buffer.set_pending(copy.clone());
		self.pending.push((index, copy));
		Ok(buffer)
	}

	/// Wait for every copy that reads decode surface `index`, before the parser reuses it. AV1 can
	/// show one picture several times.
	pub(super) fn wait_surface(&mut self, index: usize) -> Result<(), cuda::Error> {
		while let Some(position) = self.pending.iter().position(|(surface, _)| *surface == index) {
			self.complete(position)?;
		}
		// Another surface's copy may have failed on the caller's thread.
		self.check_usable()
	}

	/// Wait for every copy, so that no caller's picture keeps a surface mapped or the decoder alive.
	///
	/// Continues waiting for later entries even if an earlier one fails, so every in-flight copy
	/// that can finish is fenced before teardown.
	pub(super) fn drain(&mut self) -> Result<(), cuda::Error> {
		let mut first = Ok(());
		while !self.pending.is_empty() {
			if let Err(error) = self.complete(0)
				&& first.is_ok()
			{
				first = Err(error);
			}
		}
		first?;
		self.check_usable()
	}

	/// Wait for the oldest copies until at most `keep` are left.
	fn complete_oldest(&mut self, keep: usize) -> Result<(), cuda::Error> {
		while self.pending.len() > keep {
			self.complete(0)?;
		}
		// Even a successful wait may have failed to unmap its surface.
		self.check_usable()
	}

	fn complete(&mut self, position: usize) -> Result<(), cuda::Error> {
		let (_, copy) = self.pending.remove(position);
		copy.complete()
	}
}

impl Drop for Hardware {
	fn drop(&mut self) {
		let _ = self.drain();
	}
}

/// A mapped output surface, unmapped on drop, even by a panic.
struct Mapped {
	object: Arc<Object>,
	address: u64,
}

impl Drop for Mapped {
	fn drop(&mut self) {
		let object = &self.object;
		// SAFETY: after a successful bind the context is current, the surface is mapped,
		// and its copy never ran or is done.
		if object.device.bind().is_err() || unsafe { (object.api.unmap_video_frame)(object.raw, self.address) }.0 != 0 {
			// Never reuse or destroy a decoder with an outstanding mapping.
			object.retired.store(true, Ordering::Release);
		}
	}
}
