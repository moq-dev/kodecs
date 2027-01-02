//! What the parser's callbacks do: open the hardware decoder, decode into it, and copy pictures out.

use core::ffi::{c_int, c_void};
use std::{
	any::Any,
	collections::VecDeque,
	panic::{AssertUnwindSafe, catch_unwind},
	sync::Arc,
};

use super::{
	Codec, Config, Deinterlace, Error, Picture,
	caps::{self, Coded},
	hardware::{Geometry, Hardware, Mode},
	pool,
};
use crate::{
	api::{self, Available, Batch, Callback, FormatError, Refused, Reuse},
	cuda::{self, Buffers, Device, Size, Stream},
	cuvid,
	sys::{
		cuviddec::{CUVIDPICPARAMS, cudaVideoChromaFormat, cudaVideoCodec, cudaVideoDeinterlaceMode},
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
	/// The validity mask in `batch` lets a sequence or flush forget all tags at once.
	batch: Batch,
	timestamps: [u64; 32],
	/// Reuse the output queue across packets. A failed call discards its suffix.
	pub(super) ready: VecDeque<Picture>,
	/// The current call's first failure, which a callback can only signal to the parser.
	failure: Option<Failure>,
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

const EMPTY: Batch = Batch {
	current: None,
	valid: 0,
	decodes: 0,
	displays: 0,
	peak: 0,
};

impl State {
	pub(super) fn new(api: &'static cuvid::Api, device: Arc<dyn Device>, stream: Stream, config: Config) -> Self {
		Self {
			api,
			device,
			stream,
			config,
			active: None,
			refused: None,
			batch: EMPTY,
			timestamps: [0; 32],
			ready: VecDeque::new(),
			failure: None,
		}
	}

	/// What a parser for these callbacks runs on.
	pub(super) fn driver(&self) -> (&'static cuvid::Api, Arc<dyn Device>) {
		(self.api, self.device.clone())
	}

	/// Get ready for the callbacks of an access unit with `timestamp`, or of the end of the stream.
	pub(super) fn begin(&mut self, timestamp: Option<u64>) -> Result<usize, cuda::Error> {
		self.batch = api::packet(self.batch, timestamp);
		if timestamp.is_none() {
			self.refused = None;
		}
		self.device.bind()?;
		Ok(self.ready.len())
	}

	/// Keep the pictures or report the first failure of the callbacks or parser. The
	/// parser calls back for nothing after a refused sequence header, so its reason stands until the
	/// next one or the end of the stream.
	pub(super) fn finish(&mut self, start: usize, parsed: Result<(), cuda::Error>) -> Result<(), Failure> {
		let failure = (self.failure.take())
			.or(parsed.err().map(Failure::from))
			.or(self.refused.clone().map(Failure::from));
		let Some(failure) = failure else {
			return Ok(());
		};
		self.ready.truncate(start);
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
		let count = format.min_num_decode_surfaces;
		let coded = Size::new(format.coded_width, format.coded_height);
		let crop = format.display_area;
		let geometry = Geometry::new(coded, [crop.left, crop.top, crop.right, crop.bottom], self.config.scale)?;
		let mode = Mode {
			codec: self.config.codec,
			deinterlace: deinterlace_mode(self.config.deinterlace, format.progressive_sequence != 0),
		};
		// The active decoder always belongs to this device and queue.
		let active = self.active.as_ref().map(|a| Available {
			surfaces: a.hardware.surfaces,
			max: (a.hardware.max.width, a.hardware.max.height),
			usable: !a.failed && !a.hardware.is_retired() && a.hardware.mode == mode,
			same: a.geometry == geometry,
		});
		let pool = self
			.config
			.pool
			.as_ref()
			.map(|p| (p.max_size().width, p.max_size().height, pool::SURFACES));
		let plan = api::sequence(
			self.batch,
			count,
			format.bit_depth_luma_minus8,
			format.bit_depth_chroma_minus8,
			format.chroma_format == cudaVideoChromaFormat::cudaVideoChromaFormat_420,
			mode.codec == Codec::Av1,
			(coded.width, coded.height),
			active,
			pool,
		)
		.map_err(|error| match error {
			FormatError::Depth => unsupported_format(format),
			FormatError::Surfaces => Error::Unsupported(format!(
				"NVDEC requested {count} decode surfaces, above the limit of 32"
			)),
		})?;
		self.batch = plan.batch;
		let surfaces = plan.surfaces;

		// Even a decoder with room to spare refuses pictures below the GPU's minimum.
		//
		// SAFETY: the context is current.
		unsafe { caps::check(self.api, &*self.device, mode.codec, Coded::Exact(coded)) }?;
		let queue_depth = self.config.queue_depth.get();
		if let Some(active) = &mut self.active {
			match plan.reuse {
				Reuse::Keep => return Ok(active.hardware.surfaces),
				Reuse::Resize => {
					// SAFETY: the context is current and the plan fits this decoder.
					if unsafe { active.resize(geometry) }? {
						return Ok(active.hardware.surfaces);
					}
				}
				Reuse::Replace => {}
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
		let pool = self
			.config
			.pool
			.as_ref()
			.filter(|p| plan.pool && supports(p.max_size()).is_ok());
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
		// SAFETY: the parser's parameters are valid for the callback.
		let (raw, second) = unsafe { ((*params).CurrPicIdx, (*params).second_field) };
		let surfaces = active.hardware.surfaces;
		let (batch, index, stamp, lost) =
			api::picture(self.batch, &self.timestamps, surfaces, raw, Callback::Decode(second))
				.map_err(|why| refused(why, "CurrPicIdx", raw, surfaces))?;
		// The surface may be one a queued copy of an earlier picture still reads.
		if let Err(error) = active.hardware.wait_surface(index) {
			self.refused = Some(Error::Cuda(error.clone()));
			self.release();
			return Err(error.into());
		}
		// SAFETY: as this function requires.
		if let Err(error) = unsafe { active.hardware.decode(params) } {
			// The driver may have overwritten the old picture before failing.
			self.batch.valid = lost;
			return Err(error.into());
		}
		self.batch = batch;
		self.timestamps[index] = stamp;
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
		let surfaces = active.hardware.surfaces;
		let raw = info.picture_index;
		let (batch, index, timestamp, _) = api::picture(
			self.batch,
			&self.timestamps,
			surfaces,
			raw,
			Callback::Display(self.config.codec == Codec::Av1),
		)
		.map_err(|why| refused(why, "picture_index", raw, surfaces))?;
		self.ready.try_reserve(1).map_err(|_| cuda::Error::Call {
			call: "NVDEC output queue allocation",
			status: cuda::Status(cudarc::driver::sys::CUresult::CUDA_ERROR_OUT_OF_MEMORY as u32),
		})?;
		self.batch = batch;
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
		self.ready.push_back(Picture {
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
		if active.pooled
			&& !active.failed
			&& drained.is_ok()
			&& let Some(pool) = &self.config.pool
		{
			pool.give(active.hardware);
		}
	}
}

impl Drop for State {
	fn drop(&mut self) {
		self.release();
	}
}

impl Active {
	/// # Safety
	///
	/// The context must be current, the parser in its sequence callback,
	/// and the new geometry must fit the active decoder.
	unsafe fn resize(&mut self, geometry: Geometry) -> Result<bool, cuda::Error> {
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

fn refused(reason: Refused, name: &str, index: c_int, surfaces: c_int) -> Error {
	Error::Unsupported(match reason {
		Refused::Missing => return no_sequence(),
		Refused::Index => format!("NVDEC {name} {index} is outside {surfaces} decode surfaces"),
		Refused::DecodeBurst => "too many NVDEC decode callbacks in one parse call".into(),
		Refused::DisplayBurst => "too many NVDEC display callbacks in one parse call".into(),
		Refused::Surfaces => "invalid NVDEC surface count".into(),
		Refused::Field => "invalid NVDEC second_field".into(),
	})
}

fn unsupported_format(format: &CUVIDEOFORMAT) -> Error {
	let depth = 8 + u16::from(format.bit_depth_luma_minus8.max(format.bit_depth_chroma_minus8));
	let chroma = match format.chroma_format {
		cudaVideoChromaFormat::cudaVideoChromaFormat_Monochrome => "Monochrome",
		cudaVideoChromaFormat::cudaVideoChromaFormat_420 => "Yuv420",
		cudaVideoChromaFormat::cudaVideoChromaFormat_422 => "Yuv422",
		cudaVideoChromaFormat::cudaVideoChromaFormat_444 => "Yuv444",
		other => return Error::Unsupported(format!("chroma format {other:?}")),
	};
	Error::Unsupported(format!("{depth}-bit {chroma}, where only 8-bit Yuv420 fits NV12"))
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
		// Only the two dimensions are needed. Do not read the trailing reserved bytes.
		let extended = format.cast::<CUVIDEOFORMATEX>();
		let width = (*extended).__bindgen_anon_1.av1.max_width;
		let height = (*extended).__bindgen_anon_1.av1.max_height;
		Size::new(width.max(coded.width), height.max(coded.height))
	}
}

/// Run a callback body, returning what it returns or 0, which fails the parser's call, after an
/// error or a panic, which must not unwind into the driver.
///
/// # Safety
///
/// `user` must be the live [`State`] the parser was created with, with no reference to it in use.
unsafe fn guard(user: *mut c_void, sequence: bool, body: impl FnOnce(&mut State) -> Result<c_int, Error>) -> c_int {
	// SAFETY: the caller vouches for `user`.
	let Some(state) = (unsafe { user.cast::<State>().as_mut() }) else {
		return 0;
	};
	// A new format must still replace a failed decoder if the parser continues.
	if state.failure.is_some() && !sequence {
		return 0;
	}
	// A panic's half-done work is dropped: `finish` marks the decoder failed and the pictures go.
	let failure = match catch_unwind(AssertUnwindSafe(|| body(state))) {
		Ok(Ok(value)) => return value,
		Ok(Err(error)) => Failure::Error(error),
		Err(panic) => Failure::Panic(panic),
	};
	if let Some(active) = &mut state.active {
		active.failed = true;
	}
	state.failure.get_or_insert(failure);
	0
}

/// A new or repeated sequence header: returns how many surfaces the parser may cycle through.
pub(super) unsafe extern "C" fn sequence_callback(user: *mut c_void, format: *mut CUVIDEOFORMAT) -> c_int {
	// SAFETY: the parser passes its user pointer and a valid format, only during a parse call, when
	// the decoder holds no reference to the state and has made the context current.
	unsafe {
		guard(user, true, |state| {
			let result = match format.as_ref() {
				Some(header)
					if header.codec == state.config.codec.raw()
						&& header.progressive_sequence <= 1
						// Only AV1's `max_size` reads the data, which starts with two 4-byte sizes.
						&& (header.codec != cudaVideoCodec::cudaVideoCodec_AV1
							|| matches!(header.seqhdr_data_length, 0 | 8..=1024)) =>
				{
					state.sequence(header, max_size(format))
				}
				_ => Err(Error::Unsupported("invalid NVDEC sequence header".into())),
			};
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
	unsafe {
		guard(user, false, |state| {
			if params.is_null() {
				return Err(Error::Unsupported("null NVDEC picture parameters".into()));
			}
			state.decode(params).map(|()| 1)
		})
	}
}

/// A decoded picture, in output order. A null `info` marks the end of the stream.
pub(super) unsafe extern "C" fn display_callback(user: *mut c_void, info: *mut CUVIDPARSERDISPINFO) -> c_int {
	// SAFETY: as in `sequence_callback`.
	unsafe {
		guard(user, false, |state| match info.as_ref() {
			Some(info)
				if (0..=1).contains(&info.progressive_frame)
					&& (0..=1).contains(&info.top_field_first)
					&& matches!(info.repeat_first_field, -1..=2 | 4) =>
			{
				state.display(info).map(|()| 1)
			}
			Some(_) => Err(Error::Unsupported("invalid NVDEC display flags".into())),
			None => Ok(1),
		})
	}
}
