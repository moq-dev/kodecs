//! H.264, H.265, and AV1 decoding on NVDEC, into [`cuda::Buffer`]s.

use core::ffi::c_ulong;
use std::{
	fmt,
	num::NonZeroUsize,
	panic::resume_unwind,
	ptr::{self, NonNull},
	sync::Arc,
};

use cudarc::driver::CudaContext;

use crate::{
	LoadError,
	cuda::{self, Device, Size, Stream, check},
	cuvid,
	sys::{
		cuviddec::cudaVideoCodec,
		nvcuvid::{CUVIDPARSERPARAMS, CUVIDSOURCEDATAPACKET, CUvideopacketflags, CUvideoparser},
	},
};

mod caps;
#[cfg(any(test, feature = "fuzz"))]
pub(crate) mod fuzz;
mod hardware;
#[cfg(any(test, feature = "fuzz"))]
#[cfg_attr(
	not(test),
	expect(dead_code, reason = "only the unit tests script or inspect all of it")
)]
mod mock;
mod pool;
mod state;

pub use pool::Pool;

/// Probe whether the NVDEC driver and its dynamically loaded entry points are available.
///
/// This performs no device or codec query. Use [`Decoder::open`] to validate a particular GPU
/// and stream configuration.
pub fn load() -> Result<(), LoadError> {
	cuvid::Api::get().map(|_| ())
}

use caps::Coded;
use state::{Failure, State};

/// Widen to C's `unsigned long`, which is 64 bits on Linux and 32 on Windows, where clippy rejects
/// `into` as a conversion to the same type.
fn ulong(value: u32) -> c_ulong {
	value as c_ulong
}

/// A failed decode.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
	/// This decoder or this GPU cannot decode the stream, and trying again changes nothing.
	#[error("unsupported: {0}")]
	Unsupported(String),

	/// A CUDA or NVDEC call failed, or the driver is missing.
	#[error(transparent)]
	Cuda(#[from] cuda::Error),

	/// An earlier [`flush`](Decoder::flush) failed to start new input, so the decoder is done.
	#[error("the decoder ended when a flush failed: {0}")]
	Ended(cuda::Error),
}

/// The bitstream format to decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Codec {
	/// H.264 (AVC), as Annex B.
	H264,
	/// H.265 (HEVC), as Annex B.
	H265,
	/// AV1, as low-overhead OBUs. Needs a GPU from Ampere on.
	Av1,
}

impl Codec {
	fn raw(self) -> cudaVideoCodec {
		match self {
			Self::H264 => cudaVideoCodec::cudaVideoCodec_H264,
			Self::H265 => cudaVideoCodec::cudaVideoCodec_HEVC,
			Self::Av1 => cudaVideoCodec::cudaVideoCodec_AV1,
		}
	}
}

/// What a decoder does with pictures made of two fields. Either way it returns one picture for each,
/// at the first field's time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Deinterlace {
	/// Deinterlace pictures the stream marks as interlaced.
	#[default]
	Auto,
	/// Leave both fields woven together.
	Off,
	/// Deinterlace every picture, even one the stream marks as progressive.
	Always,
}

/// How to open a [`Decoder`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Config {
	/// The bitstream format.
	pub codec: Codec,
	/// The stream's picture size, before or after cropping, when known. [`Decoder::open`] refuses one
	/// past the GPU's limit.
	pub size: Option<Size>,
	/// Scale pictures to this size, both sides even, as they are decoded. Unless set, pictures keep
	/// the stream's size after cropping, less an odd last row or column.
	pub scale: Option<Size>,
	/// What to do with interlaced pictures.
	pub deinterlace: Deinterlace,
	/// Where to take a hardware decoder from, and return it to.
	pub pool: Option<Pool>,
	/// How many pictures the GPU may still be copying out of the decoder, 2 unless set, and at most
	/// [`MAX_QUEUE_DEPTH`]. Each past the first lets the next picture decode without waiting for an
	/// earlier one's copy, for one more output surface of GPU memory.
	///
	/// Defaults to 2 because on an RTX 3070 Ti it is about 40% faster than 1 while 4 adds no speed.
	/// [`Decoder::decode`] and [`Decoder::receive`] still hand each picture over at once, so a
	/// paced stream gets no extra delay; it costs one more output surface.
	pub queue_depth: NonZeroUsize,
}

/// The largest [`Config::queue_depth`].
pub const MAX_QUEUE_DEPTH: usize = 8;

const DEFAULT_QUEUE_DEPTH: NonZeroUsize = NonZeroUsize::new(2).unwrap();

impl Config {
	/// Decode 8-bit 4:2:0 `codec` at the stream's own size.
	#[must_use]
	pub fn new(codec: Codec) -> Self {
		Self {
			codec,
			size: None,
			scale: None,
			deinterlace: Deinterlace::Auto,
			pool: None,
			queue_depth: DEFAULT_QUEUE_DEPTH,
		}
	}

	/// Refuse what no GPU or this decoder could do.
	fn check(&self) -> Result<(), Error> {
		if self.queue_depth.get() > MAX_QUEUE_DEPTH {
			return Err(cuda::Error::Invalid(format!(
				"queue depth {} is above the limit of {MAX_QUEUE_DEPTH}",
				self.queue_depth
			))
			.into());
		}
		if let Some(scale) = self.scale {
			hardware::check_scale(scale)?;
		}
		Ok(())
	}
}

/// A decoded picture.
#[derive(Debug)]
#[non_exhaustive]
pub struct Picture {
	/// The pixels, in a buffer the decoder reuses once this drops. The GPU may still be copying them
	/// in: whatever uses the buffer waits for that, and reports it if the copy fails.
	pub buffer: cuda::Buffer,
	/// What [`Decoder::decode`] was given with the picture's access unit.
	pub timestamp: u64,
}

/// An NVDEC decoder, returning 8-bit NV12 pictures in output order.
///
/// The driver's parser reports no left or top cropping, so a stream that has some comes out with those
/// columns and rows still attached.
///
/// The driver's parser is not thread-safe, so a decoder cannot leave its thread. The pictures can.
///
/// ```compile_fail,E0277
/// fn is_send<T: Send>() {}
/// is_send::<kodecs_nvenc::decode::Decoder>();
/// ```
///
/// # Examples
///
/// ```no_run
/// use kodecs_nvenc::{cuda, decode::{Codec, Config, Decoder}};
///
/// # let access_units: Vec<Vec<u8>> = Vec::new();
/// let mut decoder = Decoder::open(&cuda::open(0)?, &Config::new(Codec::H264))?;
/// for (index, access_unit) in access_units.iter().enumerate() {
///     decoder.decode(access_unit, index as u64)?;
///     while let Some(picture) = decoder.receive() {
///         println!("{} is {}", picture.timestamp, picture.buffer.size());
///     }
/// }
/// // The parser holds reordered pictures until the stream ends.
/// decoder.flush()?;
/// while let Some(picture) = decoder.receive() {
///     let mut nv12 = Vec::new();
///     picture.buffer.download(&mut nv12)?;
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct Decoder {
	/// Its callbacks use `state`, so it is destroyed first. An error once a flush could not replace
	/// it.
	parser: Result<Parser, cuda::Error>,
	state: Shared,
	codec: Codec,
}

impl Decoder {
	/// Open a decoder in `cuda`'s context.
	///
	/// The hardware decoder itself is created with the first picture, since only the bitstream tells
	/// its exact format.
	///
	/// # Errors
	///
	/// Returns [`Error::Unsupported`] when the GPU cannot decode the configured codec, chroma, bit
	/// depth, or size, or this decoder cannot return it, and [`Error::Cuda`] without the driver, when
	/// `scale` is not even, or when `queue_depth` is above [`MAX_QUEUE_DEPTH`].
	pub fn open(cuda: &Arc<CudaContext>, config: &Config) -> Result<Self, Error> {
		let api = cuvid::Api::get().map_err(cuda::Error::from)?;
		Self::with_driver(api, cuda.clone(), config)
	}

	fn with_driver(api: &'static cuvid::Api, device: Arc<dyn Device>, config: &Config) -> Result<Self, Error> {
		config.check()?;
		device.bind()?;
		let coded = config.size.map_or(Coded::Unknown, Coded::AtLeast);
		// SAFETY: the context is current.
		unsafe { caps::check(api, &*device, config.codec, coded) }?;

		let stream = Stream::new(&device)?;
		let state = Shared::new(State::new(api, device, stream, config.clone()));
		Ok(Self {
			// SAFETY: the parser drops before `state`, and only `state` hands out references.
			parser: Ok(unsafe { Parser::new(&state, config.codec) }?),
			state,
			codec: config.codec,
		})
	}

	/// Decode one access unit, tagging its picture with `timestamp`.
	///
	/// The pictures it completes are ready for [`receive`](Self::receive) when this returns. The
	/// timestamp comes back with its own picture whatever its value, so it can be any tag.
	///
	/// # Errors
	///
	/// Returns [`Error::Unsupported`] when the stream has a format, or changes to one, that this
	/// decoder or GPU cannot decode, and again for each access unit until the format changes. An
	/// out-of-range picture index or an excessive callback batch is also unsupported for that
	/// access unit and can recover on the next packet. Returns [`Error::Cuda`] when the driver
	/// fails, or an earlier picture's copy did. Either way this call's pictures are dropped, and the
	/// next keyframe can decode again.
	pub fn decode(&mut self, access_unit: &[u8], timestamp: u64) -> Result<(), Error> {
		let Ok(payload_size) = c_ulong::try_from(access_unit.len()) else {
			return Err(cuda::Error::Invalid("the access unit is too long".into()).into());
		};
		// The tag stays out of the packet: the parser sorts timestamps into output order, which
		// moves any but a presentation time onto another picture.
		let mut packet = CUVIDSOURCEDATAPACKET {
			// Without it the parser waits for the next access unit to know this one ended.
			flags: ulong(CUvideopacketflags::CUVID_PKT_ENDOFPICTURE.0),
			payload_size,
			payload: access_unit.as_ptr(),
			timestamp: 0,
		};
		self.parse(&mut packet, Some(timestamp)).map_err(Failure::raise)
	}

	/// Take the next picture in output order, or `None` until more input completes one.
	pub fn receive(&mut self) -> Option<Picture> {
		self.state.get().ready.pop_front()
	}

	/// End the stream, so [`receive`](Self::receive) returns every picture still held. The next
	/// access unit starts a new one, and reuses the hardware decoder.
	///
	/// # Errors
	///
	/// Returns [`Error::Cuda`] when the held pictures fail to decode, dropping them, and
	/// [`Error::Ended`] when the decoder cannot take new input.
	pub fn flush(&mut self) -> Result<(), Error> {
		let mut packet = CUVIDSOURCEDATAPACKET {
			flags: ulong(CUvideopacketflags::CUVID_PKT_ENDOFSTREAM.0),
			payload_size: 0,
			payload: ptr::null(),
			timestamp: 0,
		};
		let parsed = self.parse(&mut packet, None);
		if self.parser.is_ok() {
			// A parser never decodes again past the end of a stream, not even after a discontinuity
			// packet, so the next one goes to a new parser whatever this drain did.
			//
			// SAFETY: as in `open`.
			self.parser = unsafe { Parser::new(&self.state, self.codec) };
		}
		parsed.map_err(Failure::raise)?;
		match &self.parser {
			Ok(_) => Ok(()),
			Err(error) => Err(Error::Ended(error.clone())),
		}
	}

	/// Run one packet through the parser, whose callbacks decode and copy out pictures before it
	/// returns.
	fn parse(&mut self, packet: &mut CUVIDSOURCEDATAPACKET, timestamp: Option<u64>) -> Result<(), Failure> {
		let parser = match &self.parser {
			Ok(parser) => parser,
			Err(error) => return Err(Error::Ended(error.clone()).into()),
		};
		let start = self.state.get().begin(timestamp)?;
		// SAFETY: `begin` made the context current, the parser is live, and the packet's payload is
		// borrowed for the call. No reference to the state is live while its callbacks take theirs.
		let status = unsafe { (parser.api.parse_video_data)(parser.raw, packet) };
		self.state.get().finish(start, check("cuvidParseVideoData", status))
	}
}

impl fmt::Debug for Decoder {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Decoder")
			.field("codec", &self.codec)
			.field("ready", &self.state.view().ready.len())
			.finish_non_exhaustive()
	}
}

/// The callbacks' state at a stable address. The parser keeps a raw pointer to it, so it lives
/// behind one rather than in a `Box`, whose every use would invalidate the parser's.
struct Shared(NonNull<State>);

impl Shared {
	fn new(state: State) -> Self {
		Self(NonNull::from(Box::leak(Box::new(state))))
	}

	fn view(&self) -> &State {
		// SAFETY: the box is live, the parser is idle, and `get` requires exclusive access.
		unsafe { self.0.as_ref() }
	}

	/// The state, between parser calls.
	fn get(&mut self) -> &mut State {
		// SAFETY: the box is live until drop. The parser takes its own reference only during a call,
		// when `parse` holds none, and `&mut self` excludes any other.
		unsafe { self.0.as_mut() }
	}
}

impl Drop for Shared {
	fn drop(&mut self) {
		// SAFETY: it came from a box, and the parser using it is gone.
		drop(unsafe { Box::from_raw(self.0.as_ptr()) });
	}
}

/// A bitstream parser, destroyed on drop.
struct Parser {
	api: &'static cuvid::Api,
	device: Arc<dyn Device>,
	raw: CUvideoparser,
}

impl Parser {
	/// # Safety
	///
	/// The parser must drop before `state`.
	unsafe fn new(state: &Shared, codec: Codec) -> Result<Self, cuda::Error> {
		let (api, device) = state.view().driver();
		let mut params = CUVIDPARSERPARAMS {
			CodecType: codec.raw(),
			// The sequence callback replaces it with what the stream needs.
			ulMaxNumDecodeSurfaces: 1,
			// Return each picture as soon as output order allows.
			ulMaxDisplayDelay: 0,
			pUserData: state.0.as_ptr().cast(),
			pfnSequenceCallback: Some(state::sequence_callback),
			pfnDecodePicture: Some(state::decode_callback),
			pfnDisplayPicture: Some(state::display_callback),
			..Default::default()
		};
		device.bind()?;
		let mut raw = ptr::null_mut();
		// SAFETY: `params` is initialized, and the caller keeps the state it points at alive.
		check("cuvidCreateVideoParser", unsafe {
			(api.create_video_parser)(&mut raw, &mut params)
		})?;
		if raw.is_null() {
			return Err(cuda::Error::Invalid(
				"cuvidCreateVideoParser returned a null handle".into(),
			));
		}
		Ok(Self { api, device, raw })
	}
}

impl Drop for Parser {
	fn drop(&mut self) {
		if self.device.bind().is_ok() {
			// SAFETY: the parser is live, its context current, and no call is running.
			unsafe { (self.api.destroy_video_parser)(self.raw) };
		}
	}
}

impl Failure {
	/// The error to return, or the panic a callback caught, continued now that no driver frame is
	/// on the stack.
	fn raise(self) -> Error {
		match self {
			Self::Error(error) => error,
			Self::Panic(payload) => resume_unwind(payload),
		}
	}
}

#[cfg(test)]
mod model;
#[cfg(test)]
mod test;
