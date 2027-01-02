//! H.264, H.265, and AV1 encoding on NVENC, from [`cuda::Buffer`]s.

use std::{ffi::c_void, fmt, mem, num::NonZeroU32, ptr, sync::Arc};

use cudarc::driver::CudaContext;

use crate::{
	EncodeError, ErrorKind, LoadError,
	api::{Action, Limit, Ring, advance},
	cuda::{self, Device, Size},
	sys::nvEncodeAPI::{
		NV_ENC_BUFFER_FORMAT, NV_ENC_CAPS, NV_ENC_CONFIG, NV_ENC_INITIALIZE_PARAMS, NV_ENC_INITIALIZE_PARAMS_VER,
		NV_ENC_PIC_FLAGS, NV_ENC_PIC_PARAMS, NV_ENC_PIC_PARAMS_VER, NV_ENC_PIC_STRUCT, NV_ENC_PIC_TYPE,
		NV_ENC_RECONFIGURE_PARAMS, NV_ENC_RECONFIGURE_PARAMS_VER, NV_ENC_TUNING_INFO,
	},
};

mod api;
mod config;
#[cfg(any(test, feature = "fuzz"))]
pub(crate) mod fuzz;
#[cfg(any(test, feature = "fuzz"))]
#[cfg_attr(
	not(test),
	expect(dead_code, reason = "only the unit tests script or inspect all of it")
)]
mod mock;
mod session;

pub use config::{
	Codec, Color, Config, Framerate, MAX_QUEUE_DEPTH, Matrix, Preset, Primaries, Profile, Qp, QpValue, QualityLevel,
	Rate, Transfer,
};

/// Probe whether the NVENC driver and its dynamically loaded entry points are available.
pub fn load() -> Result<(), LoadError> {
	api::get().map(|_| ())
}

use api::EncodeAPI;
use session::{Failure, Session};

/// A failed encode.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
	/// The NVENC driver is missing, or older than this crate needs.
	#[error("NVENC unavailable: {0}")]
	Load(#[from] LoadError),

	/// The picture is smaller than this GPU encodes.
	#[error("a {size} picture is below this GPU's {codec} minimum of {minimum}")]
	BelowMinimum {
		/// The format asked for.
		codec: Codec,
		/// The picture size asked for.
		size: Size,
		/// The smallest size that opens. The driver's own limits can be odd, and these round up.
		minimum: Size,
	},

	/// This GPU cannot do what was asked, and trying again changes nothing.
	#[error("unsupported: {0}")]
	Unsupported(String),

	/// The caller asked for something no GPU could do, such as an odd size.
	#[error("{0}")]
	Invalid(String),

	/// [`Config::queue_depth`] pictures already wait for [`Encoder::receive`].
	#[error("the encoder's queue is full")]
	QueueFull,

	/// The driver refused a call. An encoder that was already open still works.
	#[error("{call}: {error}")]
	Call {
		/// The driver function.
		call: &'static str,
		/// What it answered. [`ErrorKind::EncoderBusy`] says to try again in a few milliseconds.
		error: EncodeError,
	},

	/// A call failed that may leave the driver using a picture, so it is lost with every other
	/// picture in the queue that had not finished, and later calls return this too. Start again with a
	/// new encoder.
	#[error("the encoder ended when {call} failed: {error}")]
	Ended {
		/// The driver function.
		call: &'static str,
		/// What it answered.
		error: EncodeError,
	},

	/// A CUDA wait failed or the input buffer was retired.
	#[error(transparent)]
	Cuda(#[from] cuda::Error),
}

/// Whether a picture must be a keyframe.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Force {
	/// The encoder decides, by [`Config::gop`].
	#[default]
	None,
	/// Make it an IDR picture, where a decoder can start.
	Idr,
}

/// An encoded picture, whose bytes are in the vector given to [`Encoder::receive`].
#[derive(Debug)]
#[non_exhaustive]
pub struct Encoded {
	/// Whether a decoder can start here: an IDR picture, with its parameter sets.
	pub keyframe: bool,
	/// What [`Encoder::submit`] was given, now that the driver is done with it. Once every other
	/// share drops, [`Arc::try_unwrap`] lets the next picture be written to it.
	pub input: Arc<cuda::Buffer>,
}

/// An NVENC encoder, which returns pictures in the order it takes them.
///
/// It takes up to [`Config::queue_depth`] pictures before the first must be received. Pictures only
/// refer to earlier ones, so none waits for a later one.
///
/// It keeps each input's memory registered with the driver for as long as buffers use that memory,
/// since registering takes a lock every process on the GPU shares. So encode from a few buffers over
/// and over, such as those a [`Decoder`](crate::decode::Decoder) returns, rather than from new ones.
///
/// Dropping an encoder waits for its pictures and closes its session, except that the driver crashes
/// when the first of several closes before the rest. So the encoder opened while this process had no
/// other keeps its session, with its GPU memory, until every encoder open alongside it or since is
/// dropped. Meanwhile it counts toward the few sessions a GeForce GPU allows at once, so a process that
/// always has an encoder open can use one fewer.
///
/// The driver's session is not thread-safe, so an encoder cannot leave its thread:
///
/// ```compile_fail,E0277
/// fn is_send<T: Send>() {}
/// is_send::<kodecs_nvenc::encode::Encoder>();
/// ```
///
/// # Examples
///
/// ```no_run
/// use std::{num::NonZeroU32, sync::Arc};
/// use kodecs_nvenc::{cuda, encode::{Codec, Color, Config, Encoder, Force, Framerate, Profile, Rate}};
///
/// # let frames: Vec<Vec<u8>> = Vec::new();
/// let cuda = cuda::open(0)?;
/// let size = cuda::Size::new(1280, 720);
/// let rate = Rate::Constant { bitrate: NonZeroU32::new(3_000_000).unwrap(), buffer: NonZeroU32::new(300_000).unwrap() };
/// let config = Config::new(Codec::H264(Profile::High), size, Framerate::new(NonZeroU32::new(30).unwrap(), NonZeroU32::new(1).unwrap()), rate, Color::BT709);
/// let mut encoder = Encoder::open(&cuda, &config)?;
/// let mut input = cuda::Buffer::new(&cuda, size)?;
/// let mut access_unit = Vec::new();
/// for nv12 in &frames {
///     input.upload(nv12)?;
///     encoder.submit(Arc::new(input), Force::None)?;
///     access_unit.clear();
///     let encoded = encoder.receive(&mut access_unit)?.expect("a picture was submitted");
///     println!("{} bytes, keyframe: {}", access_unit.len(), encoded.keyframe);
///     input = Arc::into_inner(encoded.input).expect("nothing else shares it");
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct Encoder {
	session: Session,
	/// What the session was opened with, at the bitrate it was opened with.
	config: Config,
	/// The driver's settings for `config`. NVENC changes a session by taking them all again.
	settings: Box<NV_ENC_CONFIG>,
	/// The ring owns ordering. Slots own only the resources of their corresponding output.
	ring: Ring,
	slots: Vec<Slot>,
	inputs: Vec<Input>,
	/// Why the session is over.
	ended: Option<Failure>,
}

struct Slot {
	output: *mut c_void,
	picture: Option<Submitted>,
	locked: Option<session::Locked>,
}

/// A live slot keeps its input even after a flush, for the caller to reclaim.
struct Submitted {
	input: Arc<cuda::Buffer>,
	mapped: *mut c_void,
	data: Vec<u8>,
	keyframe: bool,
}

/// Memory registered with the session.
struct Input {
	registered: *mut c_void,
	/// Keeps the memory until it is unregistered.
	share: cuda::Share,
}

impl Encoder {
	/// Open an encoder in `cuda`'s context, which [`cuda::open`] returns.
	///
	/// # Errors
	///
	/// Returns [`Error::Load`] without the NVENC driver, [`Error::Invalid`] for a configuration no
	/// GPU takes, [`Error::BelowMinimum`] and [`Error::Unsupported`] for one this GPU does not, and
	/// [`Error::Call`] when the driver refuses it for another reason, such as too many open
	/// sessions.
	pub fn open(cuda: &Arc<CudaContext>, config: &Config) -> Result<Self, Error> {
		Self::with_driver(api::get()?, cuda.clone(), config)
	}

	fn with_driver(api: &'static EncodeAPI, device: Arc<dyn Device>, config: &Config) -> Result<Self, Error> {
		let setup = config.check()?;
		let ring = setup.ring;
		let mut session = Session::open(api, device.clone())?;
		check_codec(&session, config)?;
		check_size(&session, config)?;
		let mut settings = session.preset(config.codec.guid(), config.preset.guid(), TUNING)?;
		config.apply(&mut settings, setup);

		let mut params = initialize_params(config, &mut settings);
		// SAFETY: `params` points at `settings`. The driver copies both during the call, as `set_bitrate`
		// relies on too.
		unsafe { session.initialize(&mut params) }?;
		let depth = ring.depth;
		let mut encoder = Self {
			session,
			config: config.clone(),
			settings,
			ring,
			slots: Vec::new(),
			inputs: Vec::new(),
			ended: None,
		};
		// Should one fail, dropping the encoder destroys those before it.
		encoder
			.slots
			.try_reserve_exact(depth)
			.map_err(|_| allocation("output slots"))?;
		for _ in 0..depth {
			encoder.slots.push(Slot {
				output: encoder.session.create_output()?,
				picture: None,
				locked: None,
			});
		}
		Ok(encoder)
	}

	/// Start encoding the top left of `input`, which may be larger than the configured size, without
	/// waiting for the encode. [`receive`](Self::receive) returns the picture and `input`.
	///
	/// `input` can be shared, such as with the encoders of other bitrates, but this encoder takes it
	/// again only after returning it. The driver waits for a copy still queued into it, such as the
	/// one that fills a [`Decoder`](crate::decode::Decoder)'s picture, before it reads any of it.
	///
	/// # Errors
	///
	/// Any error drops this share of `input`, so keep another to try again, or check
	/// [`is_full`](Self::is_full) first. It forgets `force` too.
	///
	/// Returns [`Error::QueueFull`] until a picture is received. Returns [`Error::Invalid`] when
	/// `input` is smaller than the configured size, belongs to another CUDA context, has a pitch that
	/// is not a multiple of four, or is already in this encoder's queue. Returns [`Error::Cuda`] when
	/// ordering a queued copy fails or the input is retired, and [`Error::Call`] when the driver
	/// does not take the picture. The encoder still works after each of these.
	///
	/// Returns [`Error::Ended`] when a call fails that may leave the driver using the picture, or on
	/// an encoder that already ended.
	pub fn submit(&mut self, input: Arc<cuda::Buffer>, force: Force) -> Result<(), Error> {
		self.check_open()?;
		let (next, slot) = advance(self.ring, Action::Submit).ok_or(Error::QueueFull)?;
		self.check_input(&input)?;
		let registered = self.register(&input)?;
		// Success without a handle means the driver may still own the memory,
		// but we have no way to unregister or unmap it.
		if registered.is_null() {
			self.retire(input);
			return Err(self.end(session::invalid_handle(
				"NvEncRegisterResource",
				"the driver returned a null handle",
			)));
		}
		// SAFETY: `registered` was just found or made in this session, and `check_input` found it not
		// mapped. Nothing writes its memory while the queue shares the buffer, whose writers take it
		// exclusively, except a caller of the `unsafe` constructors who promised to be done. Should
		// it leave the queue without being unmapped, `end` retires the memory.
		let mapped = unsafe { self.session.map(registered) }?;
		if mapped.is_null() {
			self.retire(input);
			return Err(self.end(session::invalid_handle(
				"NvEncMapInputResource",
				"the driver returned a null handle",
			)));
		}
		let output = self.slots[slot].output;
		let mut params = NV_ENC_PIC_PARAMS {
			version: NV_ENC_PIC_PARAMS_VER,
			inputWidth: self.config.size.width,
			inputHeight: self.config.size.height,
			inputPitch: input.pitch(),
			inputBuffer: mapped,
			outputBitstream: output,
			bufferFmt: NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_NV12,
			pictureStruct: NV_ENC_PIC_STRUCT::NV_ENC_PIC_STRUCT_FRAME,
			// Unlike `pictureType`, the flag works while the driver decides picture types. For AV1
			// as well as H.264 and H.265, `codecPicParams` stays zeroed so forced keyframes never
			// start gradual intra refresh (`av1PicParams.forceIntraRefreshWithFrameCnt == 0`).
			encodePicFlags: match force {
				Force::None => 0,
				Force::Idr => NV_ENC_PIC_FLAGS::NV_ENC_PIC_FLAG_FORCEIDR.0,
			},
			..Default::default()
		};
		// SAFETY: the session is open. The queue keeps the input mapped, and it and the output
		// untouched, until `finish` reads the picture or for good.
		let submitted = self.session.check("NvEncEncodePicture", unsafe {
			(self.session.api.encode_picture)(self.session.raw(), &mut params)
		});
		let lost = match submitted {
			Ok(()) => None,
			// NeedMoreInput takes the picture without promising an output.
			Err(failure) if failure.error.kind() == ErrorKind::NeedMoreInput => Some(failure),
			// SAFETY: the driver refused the picture, so no encode reads this input.
			Err(failure) => match unsafe { self.session.unmap(mapped) } {
				Ok(()) => return Err(failure.into()),
				Err(lost) => Some(lost),
			},
		};
		debug_assert!(self.slots[slot].picture.is_none());
		self.slots[slot].picture = Some(Submitted {
			input,
			mapped,
			data: Vec::new(),
			keyframe: false,
		});
		self.ring = next;
		match lost {
			Some(failure) => Err(self.end(failure)),
			None => Ok(()),
		}
	}

	/// Whether [`submit`](Self::submit) would return [`Error::QueueFull`].
	#[must_use]
	pub fn is_full(&self) -> bool {
		self.ring.held == self.ring.depth
	}

	/// Wait for the oldest submitted picture and append its access unit (Annex B for H.264/H.265,
	/// low-overhead OBUs for AV1) to `out`. Returns `None` when nothing is left to receive.
	///
	/// Clear `out` first to reuse it for each picture.
	///
	/// # Errors
	///
	/// Returns [`Error::Call`] with [`ErrorKind::OutOfMemory`] if copying the picture
	/// fails. The same picture stays at the front of the queue for retry.
	/// Returns [`Error::Ended`] when a driver call fails, or on an encoder that already ended, leaving
	/// `out` alone. The driver may then go on using every picture it had not finished, so their inputs
	/// are [retired](cuda::Buffer). Where a VA-API encoder would recover with a new IDR picture, this
	/// needs a new encoder.
	pub fn receive(&mut self, out: &mut Vec<u8>) -> Result<Option<Encoded>, Error> {
		if self.ring.done == 0 {
			self.check_open()?;
		}
		let Some((next, slot)) = advance(self.ring, Action::Receive) else {
			return Ok(None);
		};
		// Flush saved these bytes before any later failure ended the session.
		let keyframe = if self.ring.done > 0 {
			let picture = self.slots[slot].picture.as_ref().expect("finished slot");
			out.try_reserve(picture.data.len()).map_err(|_| allocation("receive"))?;
			out.extend_from_slice(&picture.data);
			picture.keyframe
		} else {
			self.finish(slot, Some(out))?
		};
		let input = self.slots[slot].picture.take().expect("received slot").input;
		self.ring = next;
		Ok(Some(Encoded { keyframe, input }))
	}

	/// Wait for every submitted picture. They stay in the queue for [`receive`](Self::receive), and
	/// the encoder takes more once they leave room.
	///
	/// # Errors
	///
	/// As [`receive`](Self::receive), except that the pictures before the failed one can still be
	/// received.
	pub fn flush(&mut self) -> Result<(), Error> {
		self.check_open()?;
		while let Some((next, slot)) = advance(self.ring, Action::Flush) {
			let mut data = Vec::new();
			let keyframe = self.finish(slot, Some(&mut data))?;
			let picture = self.slots[slot].picture.as_mut().expect("flushed slot");
			picture.data = data;
			picture.keyframe = keyframe;
			self.ring = next;
		}
		Ok(())
	}

	/// Read and unmap the next unfinished slot, leaving the caller's output alone on failure.
	fn finish(&mut self, index: usize, mut out: Option<&mut Vec<u8>>) -> Result<bool, Error> {
		let slot = &mut self.slots[index];
		let output = slot.output;
		let mapped = slot.picture.as_ref().expect("in-flight slot").mapped;
		let start = out.as_ref().map_or(0, |v| v.len());
		// SAFETY: the driver accepted this output, which owns its pending lock exclusively.
		let kind = unsafe { self.session.read(output, &mut slot.locked, out.as_deref_mut()) }
			.map_err(|failure| self.end(failure))?
			.ok_or_else(|| allocation("bitstream copy"))?;
		// SAFETY: the driver finished with the input.
		if let Err(failure) = unsafe { self.session.unmap(mapped) } {
			if let Some(out) = out {
				out.truncate(start);
			}
			return Err(self.end(failure));
		}
		Ok(kind == NV_ENC_PIC_TYPE::NV_ENC_PIC_TYPE_IDR)
	}

	/// Hold the stream to another bitrate, or quality to another peak, from about the next picture.
	///
	/// [`Rate`]'s buffer keeps the time it lasts at the bitrate. No keyframe is forced and nothing
	/// is reset, so this can follow every update of a congestion controller.
	///
	/// # Errors
	///
	/// Returns [`Error::Invalid`] when the bitrate or the buffer would be zero or the buffer too
	/// large, [`Error::Call`] when the driver refuses, and [`Error::Ended`] once the encoder has.
	/// Until then it keeps the last bitrate it took.
	pub fn set_bitrate(&mut self, bitrate: NonZeroU32) -> Result<(), Error> {
		self.check_open()?;
		// From the opening rate, so rounding never adds up.
		let rate = self.config.rate.at(bitrate)?;
		let mut settings = *self.settings;
		rate.apply(&mut settings.rcParams);
		let mut params = NV_ENC_RECONFIGURE_PARAMS {
			version: NV_ENC_RECONFIGURE_PARAMS_VER,
			reInitEncodeParams: initialize_params(&self.config, &mut settings),
			// SAFETY: every field is an integer or a pointer, which can be zero. The flags to reset
			// the encoder and force a keyframe stay clear.
			..unsafe { mem::zeroed() }
		};
		// SAFETY: the session is open, and the driver copies `params` and `settings` during the call.
		self.session.check("NvEncReconfigureEncoder", unsafe {
			(self.session.api.reconfigure_encoder)(self.session.raw(), &mut params)
		})?;
		Ok(())
	}

	fn check_open(&self) -> Result<(), Error> {
		match &self.ended {
			Some(Failure { call, error }) => Err(Error::Ended {
				call,
				error: error.clone(),
			}),
			None => Ok(()),
		}
	}

	/// Refuse a retired buffer, or one the driver would read past the end of, misread, not reach, or
	/// map twice, and order the encode after the copies queued into it.
	fn check_input(&self, input: &Arc<cuda::Buffer>) -> Result<(), Error> {
		if self
			.slots
			.iter()
			.filter_map(|s| s.picture.as_ref())
			.any(|queued| Arc::ptr_eq(&queued.input, input))
		{
			return Err(Error::Invalid("the buffer is already in this encoder's queue".into()));
		}
		let size = self.config.size;
		if input.context() != self.session.device.context() {
			return Err(Error::Invalid("the buffer belongs to another CUDA context".into()));
		}
		if input.width() < size.width || input.height() < size.height {
			return Err(Error::Invalid(format!(
				"a {} buffer is smaller than the {size} picture",
				input.size()
			)));
		}
		if !input.pitch().is_multiple_of(4) {
			return Err(Error::Invalid(format!(
				"the buffer's pitch of {} is not a multiple of four",
				input.pitch()
			)));
		}
		// `NvEncMapInputResource` promises that work already on the legacy default stream finishes
		// before the encode reads the input. Driver 580.196.07 waits in that call, for every stream.
		input.wait_stream(cuda::Stream::DEFAULT).map_err(Error::Cuda)
	}

	/// The registration of `buffer`'s memory, made now unless an earlier picture used the memory.
	fn register(&mut self, buffer: &cuda::Buffer) -> Result<*mut c_void, Failure> {
		let session = &self.session;
		for input in self.inputs.extract_if(.., |input| input.share.is_expired()) {
			input.release(session);
		}
		if let Some(input) = self.inputs.iter().find(|input| input.share.is_of(buffer)) {
			return Ok(input.registered);
		}
		self.inputs
			.try_reserve(1)
			.map_err(|_| allocation("input registration"))?;
		// SAFETY: `check_input` compared the contexts, and the share keeps the memory.
		let registered = unsafe { self.session.register(buffer, self.config.size.width) }?;
		self.inputs.push(Input {
			registered,
			share: buffer.share(),
		});
		Ok(registered)
	}

	fn retire(&mut self, input: Arc<cuda::Buffer>) {
		input.retire();
		let busy = self.inputs.extract_if(.., |busy| busy.share.is_of(&input));
		busy.for_each(mem::forget);
		mem::forget(input);
	}

	/// End the session over `failure`, while the driver may still use every picture it has not
	/// finished: retire their inputs, and leak their registrations and memory.
	fn end(&mut self, failure: Failure) -> Error {
		while let Some((next, slot)) = advance(self.ring, Action::Retire) {
			let input = self.slots[slot].picture.take().expect("lost slot").input;
			self.ring = next;
			self.retire(input);
		}
		let Failure { call, error } = failure.clone();
		self.ended = Some(failure);
		Error::Ended { call, error }
	}
}

impl Input {
	/// Unregister the memory, and only then let go of it.
	fn release(self, session: &Session) {
		// SAFETY: only an encode that ends the session leaves its input mapped, and that one is
		// forgotten.
		if unsafe { session.unregister(self.registered) }.is_err() {
			// The driver may still refer to the memory.
			mem::forget(self);
		}
	}
}

impl Drop for Encoder {
	fn drop(&mut self) {
		let mut end_of_stream = NV_ENC_PIC_PARAMS {
			version: NV_ENC_PIC_PARAMS_VER,
			encodePicFlags: NV_ENC_PIC_FLAGS::NV_ENC_PIC_FLAG_EOS.0,
			..Default::default()
		};
		// NVENC wants a session flushed, then its resources released, then the session destroyed. A
		// session still open when the process exits deadlocks the driver's exit handler, so nothing
		// here may stop short of that.
		//
		// SAFETY: the session is open, and this holds no picture.
		unsafe { (self.session.api.encode_picture)(self.session.raw(), &mut end_of_stream) };
		// Without B pictures or lookahead each picture finishes on its own, even if that failed. One
		// that does not leaks what it uses, and ends the session.
		// Discard without allocating, including an output still locked for a retry.
		while let Some((next, slot)) = advance(self.ring, Action::Flush) {
			if self.finish(slot, None).is_err() {
				break;
			}
			self.ring = next;
		}
		for input in self.inputs.drain(..) {
			input.release(&self.session);
		}
		if self.ended.is_none() {
			for Slot { output, .. } in self.slots.drain(..) {
				// SAFETY: every picture is finished, and nothing uses the outputs again.
				unsafe { (self.session.api.destroy_bitstream_buffer)(self.session.raw(), output) };
			}
		}
	}
}

impl fmt::Debug for Encoder {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Encoder")
			.field("config", &self.config)
			.field("ended", &self.ended)
			.finish_non_exhaustive()
	}
}

/// Under it every preset returns each picture before the next. On an RTX 3070 Ti, ultra low latency was
/// no faster at a lower quality, and high quality failed to encode at P7.
const TUNING: NV_ENC_TUNING_INFO = NV_ENC_TUNING_INFO::NV_ENC_TUNING_INFO_LOW_LATENCY;

/// The parameters of a session for `config`, pointing at its `settings`.
fn initialize_params(config: &Config, settings: &mut NV_ENC_CONFIG) -> NV_ENC_INITIALIZE_PARAMS {
	// For AV1, `darWidth`/`darHeight` specify the render size (square pixels matching encode size).
	let (dar_width, dar_height) = match config.codec {
		Codec::Av1 => (config.size.width, config.size.height),
		Codec::H264(_) | Codec::H265 => (0, 0),
	};
	NV_ENC_INITIALIZE_PARAMS {
		version: NV_ENC_INITIALIZE_PARAMS_VER,
		encodeGUID: config.codec.guid(),
		presetGUID: config.preset.guid(),
		tuningInfo: TUNING,
		encodeWidth: config.size.width,
		encodeHeight: config.size.height,
		darWidth: dar_width,
		darHeight: dar_height,
		frameRateNum: config.framerate.numerator.get(),
		frameRateDen: config.framerate.denominator.get(),
		// The driver decides picture types, which the low-latency presets are tuned for.
		enablePTD: 1,
		encodeConfig: ptr::from_mut(settings),
		..Default::default()
	}
}

/// Refuse a codec or profile this GPU does not support before querying caps or presets.
fn check_codec(session: &Session, config: &Config) -> Result<(), Error> {
	let codec = config.codec;
	let guids = session.encode_guids()?;
	if !guids.contains(&codec.guid()) {
		return Err(Error::Unsupported(format!("this GPU does not encode {codec}")));
	}
	let profiles = match session.profile_guids(codec.guid()) {
		Ok(profiles) => profiles,
		Err(failure)
			if matches!(
				failure.error.kind(),
				ErrorKind::InvalidParam | ErrorKind::UnsupportedParam
			) =>
		{
			return Err(Error::Unsupported(format!("this GPU does not encode {codec}")));
		}
		Err(failure) => return Err(failure.into()),
	};
	if !profiles.contains(&codec.profile()) {
		return Err(Error::Unsupported(format!(
			"this GPU does not support the requested {codec} profile"
		)));
	}
	Ok(())
}

/// Refuse a codec or size the GPU does not encode, which the driver refuses without a reason.
fn check_size(session: &Session, config: &Config) -> Result<(), Error> {
	let (codec, size) = (config.codec, config.size);
	// Unknown when the driver reports none.
	let cap = |cap| match session.caps(codec.guid(), cap) {
		Ok(value) => Ok(value),
		// All the driver says of a codec the GPU does not encode.
		Err(failure) if failure.error.kind() == ErrorKind::InvalidParam => {
			Err(Error::Unsupported(format!("this GPU does not encode {codec}")))
		}
		Err(failure) => Err(failure.into()),
	};
	let caps = [
		cap(NV_ENC_CAPS::NV_ENC_CAPS_WIDTH_MIN)?,
		cap(NV_ENC_CAPS::NV_ENC_CAPS_HEIGHT_MIN)?,
		cap(NV_ENC_CAPS::NV_ENC_CAPS_WIDTH_MAX)?,
		cap(NV_ENC_CAPS::NV_ENC_CAPS_HEIGHT_MAX)?,
	];
	crate::api::check_caps(size.width, size.height, (caps[0], caps[1]), (caps[2], caps[3])).map_err(|error| match error
	{
		Limit::Below(w, h) => Error::BelowMinimum {
			codec,
			size,
			minimum: Size::new(w, h),
		},
		Limit::Above(w, h) => Error::Unsupported(format!(
			"a {size} picture is above this GPU's {codec} maximum of {w}x{h}"
		)),
		Limit::Malformed => Error::Unsupported(format!("invalid {codec} dimension limits {caps:?}")),
	})
}

fn allocation(call: &'static str) -> Failure {
	Failure {
		call,
		error: EncodeError::new(ErrorKind::OutOfMemory, None),
	}
}

#[cfg(test)]
mod model;
#[cfg(test)]
mod test;
