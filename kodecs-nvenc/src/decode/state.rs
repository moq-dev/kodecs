//! What the parser's callbacks do: open the hardware decoder, decode into it, and copy pictures out.

use core::ffi::{c_int, c_void};
use std::{
	any::Any,
	panic::{catch_unwind, AssertUnwindSafe},
	sync::Arc,
};

use super::{
	caps::{self, Coded},
	hardware::{holds, Geometry, Hardware, Mode},
	pool, Codec, Config, Deinterlace, Error, Picture,
};
use crate::{
	cuda::{self, Buffers, Device, Size, Stream},
	cuvid,
	sys::{
		cuviddec::{cudaVideoChromaFormat, cudaVideoCodec, cudaVideoDeinterlaceMode, CUVIDPICPARAMS},
		nvcuvid::{CUVIDEOFORMAT, CUVIDEOFORMATEX, CUVIDPARSERDISPINFO},
	},
};

/// Everything the callbacks reach through the parser's user pointer.
pub(super) struct State {
	api: &'static cuvid::Api,
	device: Arc<dyn Device>,
	/// Post-processes and copies out every picture.
	stream: Stream,
	config: Config,
	active: Option<Active>,
	/// Why the current format has no decoder.
	refused: Option<Error>,
	/// The timestamp of the access unit currently given to the parser.
	current_timestamp: Option<u64>,
	/// Each surface's timestamp, by the index the parser gives it.
	timestamps: Vec<Option<u64>>,
	/// The current call's pictures.
	pictures: Vec<Picture>,
	/// The current call's first failure, which a callback can only signal to the parser.
	failure: Option<Failure>,
	decodes_this_call: usize,
	displays_this_call: usize,
	display_surface_limit: usize,
}

/// Why a callback failed.
pub(super) enum Failure {
	Error(Error),
	Panic(Box<dyn Any + Send>),
}

impl<E: Into<Error>> From<E> for Failure {
	fn from(error: E) -> Self {
		Self::Error(error.into())
	}
}

/// The hardware decoder a stream uses.
struct Active {
	hardware: Hardware,
	geometry: Geometry,
	buffers: Buffers,
	/// Whether it goes back to the pool, having the pool's size.
	pooled: bool,
	/// Whether a call has failed, so it is destroyed rather than reused.
	failed: bool,
}

impl State {
	pub(super) fn new(api: &'static cuvid::Api, device: Arc<dyn Device>, stream: Stream, config: Config) -> Self {
		Self {
			api,
			device,
			stream,
			config,
			active: None,
			refused: None,
			current_timestamp: None,
			timestamps: Vec::new(),
			pictures: Vec::new(),
			failure: None,
			decodes_this_call: 0,
			displays_this_call: 0,
			display_surface_limit: 0,
		}
	}

	/// What a parser for these callbacks runs on.
	pub(super) fn driver(&self) -> (&'static cuvid::Api, Arc<dyn Device>) {
		(self.api, self.device.clone())
	}

	/// Get ready for the callbacks of an access unit with `timestamp`, or of the end of the stream.
	pub(super) fn begin(&mut self, timestamp: Option<u64>) -> Result<(), cuda::Error> {
		self.decodes_this_call = 0;
		self.displays_this_call = 0;
		self.display_surface_limit = 0;
		self.current_timestamp = timestamp;
		if timestamp.is_none() {
			self.refused = None;
		}
		self.device.bind()
	}

	/// The pictures the callbacks copied out, or the first failure of theirs or the parser's. The
	/// parser calls back for nothing after a refused sequence header, so its reason stands until the
	/// next one or the end of the stream.
	pub(super) fn finish(&mut self, parsed: Result<(), cuda::Error>) -> Result<Vec<Picture>, Failure> {
		let pictures = std::mem::take(&mut self.pictures);
		if self.current_timestamp.is_none() {
			self.timestamps.clear();
		}
		let failure = (self.failure.take())
			.or(parsed.err().map(Failure::from))
			.or(self.refused.clone().map(Failure::from));
		let Some(failure) = failure else {
			return Ok(pictures);
		};
		if let Some(active) = &mut self.active {
			active.failed = true;
		}
		Err(failure)
	}

	/// Get a decoder for a new or repeated sequence header, and return how many surfaces the parser
	/// may cycle through. The parser has displayed every earlier picture.
	///
	/// # Safety
	///
	/// The context must be current, and the parser in its sequence callback.
	unsafe fn sequence(&mut self, format: &CUVIDEOFORMAT, max: Size) -> Result<c_int, Error> {
		self.timestamps.clear();
		check_format(format)?;
		let coded = Size::new(format.coded_width, format.coded_height);
		let crop = format.display_area;
		let geometry = Geometry::new(coded, [crop.left, crop.top, crop.right, crop.bottom], self.config.scale)?;
		let mode = Mode {
			codec: self.config.codec,
			deinterlace: deinterlace_mode(self.config.deinterlace, format.progressive_sequence != 0),
		};
		let surface_count = usize::from(format.min_num_decode_surfaces.max(1));
		if surface_count > 32 {
			return Err(Error::Unsupported(format!(
				"NVDEC requested {surface_count} decode surfaces, above the limit of 32"
			)));
		}
		let surfaces = c_int::try_from(surface_count).expect("bounded NVDEC surface count fits c_int");

		// Even a decoder with room to spare refuses pictures below the GPU's minimum.
		//
		// SAFETY: the context is current.
		unsafe { caps::check(self.api, &*self.device, mode.codec, Coded::Exact(coded)) }?;
		let queue_depth = self.config.queue_depth.get();
		if let Some(active) = &mut self.active {
			self.display_surface_limit = self
				.display_surface_limit
				.max(usize::try_from(active.hardware.surfaces).expect("NVDEC surfaces are non-negative") + 2);
			// SAFETY: as this function requires.
			if !active.failed
				&& !active.hardware.is_retired()
				&& unsafe { active.adapt(&*self.device, mode, geometry, surfaces, queue_depth) }?
			{
				return Ok(active.hardware.surfaces);
			}
		}
		self.release();
		// Returning our decoder to the pool can evict one from another GPU. Its destructor
		// binds that context, so restore ours before querying caps or reconfiguring an idle one.
		self.device.bind()?;

		let supports = |size| {
			// SAFETY: the context is current.
			unsafe { caps::check(self.api, &*self.device, mode.codec, Coded::Exact(size)) }
		};
		// A pooled decoder has room for the pool's largest picture and enough surfaces for any stream
		// of its codec, so the next stream only reconfigures it. When the GPU cannot decode the pool's
		// size, creating at that size would fail streams it can decode, so use no pool.
		let pool = self.config.pool.as_ref().filter(|pool| {
			pool::pools(mode.codec)
				&& surfaces <= pool::SURFACES
				&& holds(pool.max_size(), coded)
				&& supports(pool.max_size()).is_ok()
		});
		let hardware = match pool {
			Some(pool) => {
				let idle = pool
					.take(|idle| idle.fits(&*self.device, mode, coded, surfaces, queue_depth))
					// SAFETY: as this function requires. One that refuses is destroyed, not returned.
					.and_then(|mut idle| unsafe { idle.reconfigure(geometry) }.is_ok().then_some(idle));
				match idle {
					Some(idle) => idle,
					None => Hardware::new(
						self.api,
						&self.device,
						mode,
						geometry,
						pool.max_size(),
						pool::SURFACES,
						queue_depth,
					)?,
				}
			}
			None => {
				// Room for the largest picture AV1 declares, when the GPU can decode it.
				let max = if supports(max).is_ok() { max } else { coded };
				Hardware::new(self.api, &self.device, mode, geometry, max, surfaces, queue_depth)?
			}
		};
		// A pooled decoder has more surfaces than this sequence asked for, and later ones may use them.
		let held = usize::try_from(hardware.surfaces).expect("NVDEC surfaces are non-negative") + 2;
		self.display_surface_limit = self.display_surface_limit.max(held);
		let active = Active {
			hardware,
			geometry,
			buffers: Buffers::new(&self.device, geometry.output(), held)?,
			pooled: pool.is_some(),
			failed: false,
		};
		Ok(self.active.insert(active).hardware.surfaces)
	}

	/// Submit one picture to the hardware.
	///
	/// # Safety
	///
	/// The context must be current, and `params` the parser's.
	unsafe fn decode(&mut self, params: *mut CUVIDPICPARAMS) -> Result<(), Error> {
		let Some(active) = &mut self.active else {
			return Err(self.refused.clone().unwrap_or_else(no_sequence));
		};
		if self.decodes_this_call >= 16 {
			return Err(Error::Unsupported(
				"too many NVDEC decode callbacks in one parse call".into(),
			));
		}
		self.decodes_this_call += 1;
		// SAFETY: the parser's parameters are valid for the callback.
		let (index, second_field) = unsafe { ((*params).CurrPicIdx, (*params).second_field) };
		let index = surface(index)?;
		let surfaces = usize::try_from(active.hardware.surfaces).expect("NVDEC surfaces are non-negative");
		if index >= surfaces {
			return Err(Error::Unsupported(format!(
				"NVDEC CurrPicIdx {index} is outside {surfaces} decode surfaces"
			)));
		}
		// The surface may be one a queued copy of an earlier picture still reads.
		if let Err(error) = active.hardware.wait_surface(index) {
			self.refused = Some(Error::Cuda(error.clone()));
			self.release();
			return Err(error.into());
		}
		// SAFETY: as this function requires.
		unsafe { active.hardware.decode(params) }?;
		// A paired second field joins the first's picture, which keeps its own timestamp.
		if second_field == 0 || self.timestamps.get(index).is_none_or(Option::is_none) {
			if self.timestamps.len() <= index {
				self.timestamps.resize(index + 1, None);
			}
			self.timestamps[index] = self.current_timestamp;
		}
		Ok(())
	}

	/// Queue a copy of a picture whose turn in output order has come, which a new sequence header,
	/// possibly later in the same packet, waits for before it replaces the decoder.
	///
	/// # Safety
	///
	/// The context must be current, and `info` the parser's.
	unsafe fn display(&mut self, info: &CUVIDPARSERDISPINFO) -> Result<(), Error> {
		let Some(active) = &mut self.active else {
			return Err(self.refused.clone().unwrap_or_else(no_sequence));
		};
		let surfaces = usize::try_from(active.hardware.surfaces).expect("NVDEC surfaces are non-negative");
		let display_limit = self.display_surface_limit.max(surfaces + 2).min(34);
		if self.displays_this_call >= display_limit {
			return Err(Error::Unsupported(
				"too many NVDEC display callbacks in one parse call".into(),
			));
		}
		self.displays_this_call += 1;
		let index = surface(info.picture_index)?;
		if index >= surfaces {
			return Err(Error::Unsupported(format!(
				"NVDEC picture_index {index} is outside {surfaces} decode surfaces"
			)));
		}
		let timestamp = match self.config.codec {
			// AV1 outputs at most one picture of each access unit, at once, and it may be one an
			// earlier access unit decoded.
			Codec::Av1 => self
				.current_timestamp
				.or_else(|| self.timestamps.get(index).copied().flatten())
				.ok_or_else(no_sequence)?,
			_ => self
				.timestamps
				.get_mut(index)
				.and_then(Option::take)
				.ok_or_else(no_sequence)?,
		};
		let progressive = info.progressive_frame != 0 && self.config.deinterlace != Deinterlace::Always;
		// SAFETY: as this function requires. The stream is this context's, and the buffers were made
		// for the decoder's target size.
		let buffer = unsafe {
			active
				.hardware
				.copy_out(info, index, progressive, &active.buffers, &self.stream)
		};
		// Detach immediately so even a callback before the next sequence cannot reuse it.
		if let Err(retired) = active.hardware.check_usable() {
			// A caller may have lost another surface while this copy was being submitted.
			self.refused = Some(Error::Cuda(buffer.as_ref().err().cloned().unwrap_or(retired)));
			self.release();
		}
		self.pictures.push(Picture {
			buffer: buffer?,
			timestamp,
		});
		Ok(())
	}

	/// Let go of the hardware decoder, back to its pool or destroyed.
	///
	/// This waits for its copies first: a picture the caller holds would otherwise keep the whole
	/// decoder alive, and a hostile stream makes a new one with every sequence header.
	fn release(&mut self) {
		let Some(mut active) = self.active.take() else {
			return;
		};
		let drained = active.hardware.drain();
		if active.pooled && !active.failed && drained.is_ok() {
			if let Some(pool) = &self.config.pool {
				pool.give(active.hardware);
			}
		}
	}
}

impl Drop for State {
	fn drop(&mut self) {
		self.release();
	}
}

impl Active {
	/// Keep decoding with this decoder after a sequence header, reconfiguring it for another picture
	/// size, or return false when it cannot.
	///
	/// # Safety
	///
	/// The context must be current, and the parser in its sequence callback.
	unsafe fn adapt(
		&mut self,
		device: &dyn Device,
		mode: Mode,
		geometry: Geometry,
		surfaces: c_int,
		queue_depth: usize,
	) -> Result<bool, cuda::Error> {
		if !self.hardware.fits(device, mode, geometry.coded, surfaces, queue_depth) {
			return Ok(false);
		}
		// Most keyframes repeat the same header.
		if self.geometry == geometry {
			return Ok(true);
		}
		// SAFETY: as this function requires.
		if unsafe { self.hardware.reconfigure(geometry) }.is_err() {
			// The new size may still work in a new decoder.
			self.failed = true;
			return Ok(false);
		}
		if self.buffers.size() != geometry.output() {
			self.buffers = self.buffers.resized(geometry.output())?;
		}
		self.geometry = geometry;
		Ok(true)
	}
}

/// The driver called back out of order.
fn no_sequence() -> Error {
	Error::Unsupported("a picture before its sequence header".into())
}

/// The index of a surface the parser names, which is negative only in error.
fn surface(index: c_int) -> Result<usize, Error> {
	usize::try_from(index).map_err(|_| no_sequence())
}

fn check_format(format: &CUVIDEOFORMAT) -> Result<(), Error> {
	let depth = bit_depth(format);
	if format.chroma_format == cudaVideoChromaFormat::cudaVideoChromaFormat_420 && depth == 8 {
		return Ok(());
	}
	let chroma = match format.chroma_format {
		cudaVideoChromaFormat::cudaVideoChromaFormat_Monochrome => "Monochrome",
		cudaVideoChromaFormat::cudaVideoChromaFormat_420 => "Yuv420",
		cudaVideoChromaFormat::cudaVideoChromaFormat_422 => "Yuv422",
		cudaVideoChromaFormat::cudaVideoChromaFormat_444 => "Yuv444",
		other => return Err(Error::Unsupported(format!("chroma format {other:?}"))),
	};
	Err(Error::Unsupported(format!(
		"{depth}-bit {chroma}, where only 8-bit Yuv420 fits NV12"
	)))
}

fn bit_depth(format: &CUVIDEOFORMAT) -> u8 {
	format
		.bit_depth_luma_minus8
		.max(format.bit_depth_chroma_minus8)
		.saturating_add(8)
}

pub(super) fn deinterlace_mode(deinterlace: Deinterlace, progressive: bool) -> cudaVideoDeinterlaceMode {
	match deinterlace {
		Deinterlace::Auto if progressive => cudaVideoDeinterlaceMode::cudaVideoDeinterlaceMode_Weave,
		Deinterlace::Off => cudaVideoDeinterlaceMode::cudaVideoDeinterlaceMode_Weave,
		Deinterlace::Auto | Deinterlace::Always => cudaVideoDeinterlaceMode::cudaVideoDeinterlaceMode_Bob,
	}
}

/// The largest picture `format` declares: AV1's sequence header has a maximum of its own.
///
/// # Safety
///
/// `format` must be the parser's, passed to the sequence callback.
unsafe fn max_size(format: *const CUVIDEOFORMAT) -> Size {
	// SAFETY: the parser passes a valid format, and with sequence header data the larger struct
	// around it, whose union holds plain integers.
	unsafe {
		let coded = Size::new((*format).coded_width, (*format).coded_height);
		if (*format).codec != cudaVideoCodec::cudaVideoCodec_AV1 || (*format).seqhdr_data_length == 0 {
			return coded;
		}
		let max = (*format.cast::<CUVIDEOFORMATEX>()).__bindgen_anon_1.av1;
		Size::new(max.max_width.max(coded.width), max.max_height.max(coded.height))
	}
}

/// Run a callback body, returning what it returns or 0, which fails the parser's call, after an
/// error or a panic, which must not unwind into the driver.
///
/// # Safety
///
/// `user` must be the live [`State`] the parser was created with, with no reference to it in use.
unsafe fn guard(user: *mut c_void, body: impl FnOnce(&mut State) -> Result<c_int, Error>) -> c_int {
	// SAFETY: the caller vouches for `user`.
	let state = unsafe { &mut *user.cast::<State>() };
	// A panic's half-done work is dropped: `finish` marks the decoder failed and the pictures go.
	let failure = match catch_unwind(AssertUnwindSafe(|| body(state))) {
		Ok(Ok(value)) => return value,
		Ok(Err(error)) => Failure::Error(error),
		Err(panic) => Failure::Panic(panic),
	};
	state.failure.get_or_insert(failure);
	0
}

/// A new or repeated sequence header: returns how many surfaces the parser may cycle through.
pub(super) unsafe extern "C" fn sequence_callback(user: *mut c_void, format: *mut CUVIDEOFORMAT) -> c_int {
	// SAFETY: the parser passes its user pointer and a valid format, only during a parse call, when
	// the decoder holds no reference to the state and has made the context current.
	unsafe {
		guard(user, |state| {
			let result = state.sequence(&*format, max_size(format));
			state.refused = result.as_ref().err().cloned();
			if result.is_err() {
				state.release();
			}
			result
		})
	}
}

/// A parsed picture, in decode order.
pub(super) unsafe extern "C" fn decode_callback(user: *mut c_void, params: *mut CUVIDPICPARAMS) -> c_int {
	// SAFETY: as in `sequence_callback`.
	unsafe { guard(user, |state| state.decode(params).map(|()| 1)) }
}

/// A decoded picture, in output order. A null `info` marks the end of the stream.
pub(super) unsafe extern "C" fn display_callback(user: *mut c_void, info: *mut CUVIDPARSERDISPINFO) -> c_int {
	// SAFETY: as in `sequence_callback`.
	unsafe {
		guard(user, |state| match info.as_ref() {
			Some(info) => state.display(info).map(|()| 1),
			None => Ok(1),
		})
	}
}
