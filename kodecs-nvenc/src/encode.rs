//! H.264 and H.265 encoding on NVENC, from [`cuda::Buffer`]s.

use std::{collections::VecDeque, ffi::c_void, fmt, mem, num::NonZeroU32, ptr, sync::Arc};

use cudarc::driver::CudaContext;

use crate::{
	cuda::{self, Device, Size},
	sys::nvEncodeAPI::{
		NV_ENC_BUFFER_FORMAT, NV_ENC_CAPS, NV_ENC_CONFIG, NV_ENC_INITIALIZE_PARAMS, NV_ENC_INITIALIZE_PARAMS_VER,
		NV_ENC_PIC_FLAGS, NV_ENC_PIC_PARAMS, NV_ENC_PIC_PARAMS_VER, NV_ENC_PIC_STRUCT, NV_ENC_PIC_TYPE,
		NV_ENC_RECONFIGURE_PARAMS, NV_ENC_RECONFIGURE_PARAMS_VER, NV_ENC_TUNING_INFO,
	},
	EncodeError, ErrorKind, LoadError,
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
	Codec, Color, Config, Framerate, Matrix, Preset, Primaries, Profile, Qp, QpValue, QualityLevel, Rate, Transfer,
	MAX_QUEUE_DEPTH,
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
	/// The driver's output buffers, one for each picture the queue holds.
	outputs: Vec<*mut c_void>,
	/// The output the next picture goes to. They are used in turn, so it is free unless the queue is
	/// full.
	next_output: usize,
	/// Pictures the driver accepted and [`Self::receive`] has not returned, oldest first.
	queue: VecDeque<Submitted>,
	inputs: Vec<Input>,
	/// Why the session is over.
	ended: Option<Failure>,
}

/// A picture the driver accepted.
struct Submitted {
	input: Arc<cuda::Buffer>,
	stage: Stage,
}

enum Stage {
	/// The driver uses the mapped input and the output.
	Encoding { output: *mut c_void, mapped: *mut c_void },
	/// The driver is done with it, and [`Encoder::flush`] read what it left.
	Finished { data: Vec<u8>, keyframe: bool },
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
		config.check()?;
		let mut session = Session::open(api, device.clone())?;
		check_size(&session, config)?;
		let mut settings = session.preset(config.codec.guid(), config.preset.guid(), TUNING)?;
		config.apply(&mut settings);

		let mut params = initialize_params(config, &mut settings);
		// SAFETY: `params` points at `settings`. The driver copies both during the call, as `set_bitrate`
		// relies on too.
		unsafe { session.initialize(&mut params) }?;
		let depth = config.queue_depth.get();
		let mut encoder = Self {
			session,
			config: config.clone(),
			settings,
			outputs: Vec::with_capacity(depth),
			next_output: 0,
			queue: VecDeque::with_capacity(depth),
			inputs: Vec::new(),
			ended: None,
		};
		// Should one fail, dropping the encoder destroys those before it.
		for _ in 0..depth {
			encoder.outputs.push(encoder.session.create_output()?);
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
		if self.is_full() {
			return Err(Error::QueueFull);
		}
		self.check_input(&input)?;
		let registered = self.register(&input)?;
		// SAFETY: `registered` was just found or made in this session, and `check_input` found it not
		// mapped. Nothing writes its memory while the queue shares the buffer, whose writers take it
		// exclusively, except a caller of the `unsafe` constructors who promised to be done. Should
		// it leave the queue without being unmapped, `end` retires the memory.
		let mapped = unsafe { self.session.map(registered) }?;
		let output = self.outputs[self.next_output];
		let mut params = NV_ENC_PIC_PARAMS {
			version: NV_ENC_PIC_PARAMS_VER,
			inputWidth: self.config.size.width,
			inputHeight: self.config.size.height,
			inputPitch: input.pitch(),
			inputBuffer: mapped,
			outputBitstream: output,
			bufferFmt: NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_NV12,
			pictureStruct: NV_ENC_PIC_STRUCT::NV_ENC_PIC_STRUCT_FRAME,
			// Unlike `pictureType`, the flag works while the driver decides picture types.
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
		if let Err(failure) = submitted {
			// The one failure that takes the picture, leaving no output to wait for. Only B pictures
			// or lookahead make the driver do that.
			let refused = failure.error.kind() != ErrorKind::NeedMoreInput;
			// SAFETY: the driver never took the input.
			let unmapped = match refused {
				true => unsafe { self.session.unmap(mapped) },
				false => Err(failure.clone()),
			};
			let Err(lost) = unmapped else {
				return Err(failure.into());
			};
			self.push(input, output, mapped);
			return Err(self.end(lost));
		}
		self.push(input, output, mapped);
		self.next_output = (self.next_output + 1) % self.outputs.len();
		Ok(())
	}

	fn push(&mut self, input: Arc<cuda::Buffer>, output: *mut c_void, mapped: *mut c_void) {
		let stage = Stage::Encoding { output, mapped };
		self.queue.push_back(Submitted { input, stage });
	}

	/// Whether [`submit`](Self::submit) would return [`Error::QueueFull`].
	#[must_use]
	pub fn is_full(&self) -> bool {
		self.queue.len() >= self.outputs.len()
	}

	/// Wait for the oldest submitted picture and append its access unit, as Annex B, to `out`. Returns
	/// `None` when nothing is left to receive.
	///
	/// Clear `out` first to reuse it for each picture.
	///
	/// # Errors
	///
	/// Returns [`Error::Ended`] when a driver call fails, or on an encoder that already ended, leaving
	/// `out` alone. The driver may then go on using every picture it had not finished, so their inputs
	/// are [retired](cuda::Buffer). Where a VA-API encoder would recover with a new IDR picture, this
	/// needs a new encoder.
	pub fn receive(&mut self, out: &mut Vec<u8>) -> Result<Option<Encoded>, Error> {
		let keyframe = match self.queue.front() {
			// Even once the encoder ended.
			Some(Submitted {
				stage: Stage::Finished { data, keyframe },
				..
			}) => {
				out.extend_from_slice(data);
				Some(*keyframe)
			}
			_ => {
				self.check_open()?;
				self.finish(0, out)?
			}
		};
		Ok(keyframe.map(|keyframe| {
			let Submitted { input, .. } = self.queue.pop_front().expect("the picture just finished");
			Encoded { keyframe, input }
		}))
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
		for index in 0..self.queue.len() {
			let mut data = Vec::new();
			// The driver need not return a picture twice, so keep what this read.
			if let Some(keyframe) = self.finish(index, &mut data)? {
				self.queue[index].stage = Stage::Finished { data, keyframe };
			}
		}
		Ok(())
	}

	/// Wait for the picture at `index`, append its bytes to `out`, and let go of its input, returning
	/// whether it is a keyframe. Returns `None` when there is no such picture or it was finished before.
	fn finish(&mut self, index: usize, out: &mut Vec<u8>) -> Result<Option<bool>, Error> {
		let Some(&Submitted {
			stage: Stage::Encoding { output, mapped },
			..
		}) = self.queue.get(index)
		else {
			return Ok(None);
		};
		let start = out.len();
		// SAFETY: the driver accepted a picture for `output`, and once this reads it the picture
		// leaves the queue or is `Finished`.
		let picture_type = unsafe { self.session.read(output, out) }.map_err(|failure| self.end(failure))?;
		// SAFETY: the driver finished with the input.
		if let Err(failure) = unsafe { self.session.unmap(mapped) } {
			out.truncate(start);
			return Err(self.end(failure));
		}
		Ok(Some(picture_type == NV_ENC_PIC_TYPE::NV_ENC_PIC_TYPE_IDR))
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
		let mut settings = self.settings.clone();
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
		if self.queue.iter().any(|queued| Arc::ptr_eq(&queued.input, input)) {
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
		// SAFETY: `check_input` compared the contexts, and the share keeps the memory.
		let registered = unsafe { self.session.register(buffer, self.config.size.width) }?;
		self.inputs.push(Input {
			registered,
			share: buffer.share(),
		});
		Ok(registered)
	}

	/// End the session over `failure`, while the driver may still use every picture it has not
	/// finished: retire their inputs, and leak their registrations and memory.
	fn end(&mut self, failure: Failure) -> Error {
		// Pictures finish in order, so those `flush` finished come first.
		let finished = |queued: &Submitted| matches!(queued.stage, Stage::Finished { .. });
		let kept = self.queue.iter().take_while(|queued| finished(queued)).count();
		for Submitted { input, .. } in self.queue.drain(kept..) {
			input.retire();
			let busy = self.inputs.extract_if(.., |busy| busy.share.is_of(&input));
			busy.for_each(mem::forget);
			mem::forget(input);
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
		let _ = self.flush();
		for input in self.inputs.drain(..) {
			input.release(&self.session);
		}
		if self.ended.is_none() {
			for output in self.outputs.drain(..) {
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
	NV_ENC_INITIALIZE_PARAMS {
		version: NV_ENC_INITIALIZE_PARAMS_VER,
		encodeGUID: config.codec.guid(),
		presetGUID: config.preset.guid(),
		tuningInfo: TUNING,
		encodeWidth: config.size.width,
		encodeHeight: config.size.height,
		frameRateNum: config.framerate.numerator.get(),
		frameRateDen: config.framerate.denominator.get(),
		// The driver decides picture types, which the low-latency presets are tuned for.
		enablePTD: 1,
		encodeConfig: ptr::from_mut(settings),
		..Default::default()
	}
}

/// Refuse a codec or size the GPU does not encode, which the driver refuses without a reason.
fn check_size(session: &Session, config: &Config) -> Result<(), Error> {
	let (codec, size) = (config.codec, config.size);
	// Unknown when the driver reports none.
	let cap = |cap| match session.caps(codec.guid(), cap) {
		Ok(value) => Ok(u32::try_from(value).ok().filter(|value| *value > 0)),
		// All the driver says of a codec the GPU does not encode.
		Err(failure) if failure.error.kind() == ErrorKind::InvalidParam => {
			Err(Error::Unsupported(format!("this GPU does not encode {codec}")))
		}
		Err(failure) => Err(failure.into()),
	};
	// Rounded to the even sides NV12 has.
	let minimum = |side| cap(side).map(|value| value.unwrap_or(1).next_multiple_of(2));
	let minimum = Size::new(
		minimum(NV_ENC_CAPS::NV_ENC_CAPS_WIDTH_MIN)?,
		minimum(NV_ENC_CAPS::NV_ENC_CAPS_HEIGHT_MIN)?,
	);
	let maximum = Size::new(
		cap(NV_ENC_CAPS::NV_ENC_CAPS_WIDTH_MAX)?.unwrap_or(u32::MAX),
		cap(NV_ENC_CAPS::NV_ENC_CAPS_HEIGHT_MAX)?.unwrap_or(u32::MAX),
	);
	if size.width > maximum.width || size.height > maximum.height {
		return Err(Error::Unsupported(format!(
			"a {size} picture is above this GPU's {codec} maximum of {maximum}"
		)));
	}
	if size.width < minimum.width || size.height < minimum.height {
		return Err(Error::BelowMinimum { codec, size, minimum });
	}
	Ok(())
}

#[cfg(test)]
mod model;
#[cfg(test)]
mod test;
