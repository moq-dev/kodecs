//! H.264 and H.265 encoding on NVENC, from [`cuda::Buffer`]s.

use std::{collections::VecDeque, ffi::c_void, fmt, mem, ptr, sync::Arc};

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
#[cfg(test)]
mod mock;
mod session;

pub use config::{
	Codec, Color, Config, Framerate, Matrix, Preset, Primaries, Profile, Qp, Rate, Transfer, MAX_QUEUE_DEPTH,
};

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

	/// The configured number of pictures is already in flight.
	#[error("the encoder queue is full")]
	QueueFull,

	/// The driver refused a call. An encoder that was already open still works.
	#[error("{call}: {error}")]
	Call {
		/// The driver function.
		call: &'static str,
		/// What it answered. [`ErrorKind::EncoderBusy`] says to try again in a few milliseconds.
		error: EncodeError,
	},

	/// A call failed that may leave the driver using a picture, so the picture is lost and every
	/// later call returns this too. Start again with a new encoder.
	#[error("the encoder ended when {call} failed: {error}")]
	Ended {
		/// The driver function.
		call: &'static str,
		/// What it answered.
		error: EncodeError,
	},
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

/// An encoded picture.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Encoded {
	/// The access unit, as Annex B.
	pub data: Vec<u8>,
	/// Whether a decoder can start here: an IDR picture, with its parameter sets.
	pub keyframe: bool,
}

/// Metadata returned by the asynchronous ring after its bytes have been written
/// into the caller's reusable output vector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Received {
	/// Whether a decoder can start here: an IDR picture, with its parameter sets.
	pub keyframe: bool,
}

/// An NVENC encoder, returning each picture's bytes before it takes the next.
///
/// It keeps each input's memory registered with the driver for as long as buffers use that memory,
/// since registering takes a lock every process on the GPU shares. So encode from a few buffers over
/// and over, such as those a [`Decoder`](crate::decode::Decoder) returns, rather than from new ones.
///
/// Dropping an encoder closes its session, except that the driver crashes when the first of several
/// closes before the rest. So the encoder opened while this process had no other keeps its session,
/// with its GPU memory, until every encoder open alongside it or since is dropped. Meanwhile it counts
/// toward the few sessions a GeForce GPU allows at once, so a process that always has an encoder open
/// can use one fewer.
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
/// use kodecs_nvenc::{cuda, encode::{Codec, Color, Config, Encoder, Force, Framerate, Profile, Rate}};
///
/// # let frames: Vec<Vec<u8>> = Vec::new();
/// let cuda = cuda::open(0)?;
/// let size = cuda::Size::new(1280, 720);
/// let rate = Rate::Constant { bitrate: 3_000_000, buffer: 300_000 };
/// let config = Config::new(Codec::H264(Profile::High), size, Framerate::new(30, 1), rate, Color::BT709);
/// let mut encoder = Encoder::open(&cuda, &config)?;
/// let mut input = cuda::Buffer::new(&cuda, size)?;
/// for nv12 in &frames {
///     input.upload(nv12)?;
///     let encoded = encoder.encode(&input, Force::None)?;
///     println!("{} bytes, keyframe: {}", encoded.data.len(), encoded.keyframe);
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct Encoder {
	session: Session,
	/// CUDA stream used by NVENC for input and output processing.
	io_stream: cuda::Stream,
	/// What the session was opened with, at the bitrate it was opened with.
	config: Config,
	/// The driver's settings for `config`. NVENC changes a session by taking them all again.
	settings: Box<NV_ENC_CONFIG>,
	/// Output bitstream buffers, one per ring slot.
	outputs: Vec<*mut c_void>,
	/// The next output slot to use for a submitted picture.
	next_output: usize,
	/// Pictures accepted by NVENC and waiting for their output.
	in_flight: VecDeque<Pending>,
	/// Whether end-of-stream has been sent.
	flushed: bool,
	inputs: Vec<Input>,
	/// Why the session is over.
	ended: Option<Failure>,
}

/// A picture accepted by NVENC whose output has not been read yet.
struct Pending {
	output: *mut c_void,
	mapped: *mut c_void,
	input: Arc<cuda::Buffer>,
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
		let session = Session::open(api, device.clone())?;
		check_size(&session, config)?;
		let mut settings = session.preset(config.codec.guid(), config.preset.guid(), TUNING)?;
		config.apply(&mut settings);

		let mut params = initialize_params(config, &mut settings);
		// SAFETY: the session is open, and the driver copies `params` and `settings` during the call, as
		// `set_bitrate` relies on too.
		session.check("NvEncInitializeEncoder", unsafe {
			(session.api.initialize_encoder)(session.raw(), &mut params)
		})?;
		let io_stream = cuda::Stream::new(&device)
			.map_err(|error| Error::Invalid(format!("creating the NVENC CUDA stream: {error}")))?;
		session.set_io_cuda_streams(io_stream.raw())?;
		let depth = config.queue_depth.get();
		let mut outputs = Vec::with_capacity(depth);
		for _ in 0..depth {
			match session.create_output() {
				Ok(output) => outputs.push(output),
				Err(error) => {
					for output in outputs {
						// SAFETY: each output belongs to this live session and is not in use.
						unsafe { (session.api.destroy_bitstream_buffer)(session.raw(), output) };
					}
					return Err(error.into());
				}
			}
		}
		Ok(Self {
			io_stream,
			outputs,
			next_output: 0,
			in_flight: VecDeque::with_capacity(depth),
			flushed: false,
			session,
			config: config.clone(),
			settings,
			inputs: Vec::new(),
			ended: None,
		})
	}

	/// Encode the top left of `input`, which may be larger than the configured size, and return its
	/// bytes.
	///
	/// This waits for the GPU, after which `input` can be written again. When it ends the encoder
	/// instead, the driver may still be reading `input`, so that is [retired](cuda::Buffer).
	///
	/// # Errors
	///
	/// Returns [`Error::Invalid`] when `input` is smaller than the configured size, belongs to
	/// another CUDA context, has a pitch that is not a multiple of four, or is retired, and
	/// [`Error::Call`] when the driver does not take it. Either way the encoder still works. Returns
	/// [`Error::Ended`] when a call fails after that, or on an encoder that already ended.
	pub fn encode(&mut self, input: &cuda::Buffer, force: Force) -> Result<Encoded, Error> {
		self.check_open()?;
		if self.flushed || !self.in_flight.is_empty() {
			return Err(Error::Invalid("the encoder has asynchronous pictures in flight".into()));
		}
		self.check_input(input)?;
		let registered = self.register(input)?;
		// SAFETY: `registered` was just found or made in this session. Its memory is only written
		// through `&mut` to the buffer borrowed here, or by a caller of the `unsafe` constructors who
		// promised to be done. Should this return without unmapping it, `end` retires the memory.
		let mapped = unsafe { self.session.map(registered) }?;
		let mut params = NV_ENC_PIC_PARAMS {
			version: NV_ENC_PIC_PARAMS_VER,
			inputWidth: self.config.size.width,
			inputHeight: self.config.size.height,
			inputPitch: input.pitch(),
			inputBuffer: mapped,
			outputBitstream: self.outputs[0],
			bufferFmt: NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_NV12,
			pictureStruct: NV_ENC_PIC_STRUCT::NV_ENC_PIC_STRUCT_FRAME,
			// Unlike `pictureType`, the flag works while the driver decides picture types.
			encodePicFlags: match force {
				Force::None => 0,
				Force::Idr => NV_ENC_PIC_FLAGS::NV_ENC_PIC_FLAG_FORCEIDR.0,
			},
			..Default::default()
		};
		// SAFETY: the session is open. The input stays mapped, and it and the output untouched, until
		// `read` returns or for good.
		let submitted = self.session.check("NvEncEncodePicture", unsafe {
			(self.session.api.encode_picture)(self.session.raw(), &mut params)
		});
		let result = match submitted {
			// SAFETY: the driver just accepted a picture for `output`.
			Ok(()) => {
				let mut data = Vec::new();
				match unsafe { self.session.read(self.outputs[0], &mut data) } {
					Ok(picture_type) => Ok(Encoded {
						data,
						keyframe: picture_type == NV_ENC_PIC_TYPE::NV_ENC_PIC_TYPE_IDR,
					}),
					Err(failure) => return Err(self.end(failure, input)),
				}
			}
			// Accepted without an output to wait for, so the driver goes on using both buffers.
			// Only B pictures or lookahead make it do that.
			Err(failure) if failure.error.kind() == ErrorKind::NeedMoreInput => {
				return Err(self.end(failure, input));
			}
			Err(failure) => Err(failure.into()),
		};
		// SAFETY: the driver finished with the input, or never took it.
		match unsafe { self.session.unmap(mapped) } {
			Ok(()) => result,
			Err(failure) => Err(self.end(failure, input)),
		}
	}

	/// Submit an NV12 picture without waiting for its bitstream.
	///
	/// The returned [`Arc`] is held until the matching call to [`Self::receive`] or
	/// [`Self::try_receive`]. A buffer can therefore be recycled immediately after it
	/// is returned, including when several encoders share the same input pool.
	/// Submission order is also output order.
	///
	/// At most [`Config::queue_depth`] pictures may be in flight. Submit a
	/// returned buffer again after receiving it when the ring is full. A full
	/// queue returns [`Error::QueueFull`] without submitting the input or
	/// remembering `force`.
	pub fn submit(&mut self, input: Arc<cuda::Buffer>, force: Force) -> Result<(), Error> {
		self.check_open()?;
		if self.flushed {
			return Err(Error::Invalid("the encoder was flushed".into()));
		}
		if self.in_flight.len() >= self.config.queue_depth.get() {
			return Err(Error::QueueFull);
		}
		self.check_input(&input)?;
		if self.in_flight.iter().any(|pending| Arc::ptr_eq(&pending.input, &input)) {
			return Err(Error::Invalid("the input buffer is already in flight".into()));
		}
		let registered = self.register(&input)?;
		// SAFETY: `registered` was made for this live input and remains mapped
		// until its pending slot is received.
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
			encodePicFlags: match force {
				Force::None => 0,
				Force::Idr => NV_ENC_PIC_FLAGS::NV_ENC_PIC_FLAG_FORCEIDR.0,
			},
			..Default::default()
		};
		// SAFETY: the session is open, and the input and output remain live in
		// the pending slot after a successful call.
		let submitted = self.session.check("NvEncEncodePicture", unsafe {
			(self.session.api.encode_picture)(self.session.raw(), &mut params)
		});
		match submitted {
			Ok(()) => {
				self.in_flight.push_back(Pending { output, mapped, input });
				self.next_output = (self.next_output + 1) % self.outputs.len();
				Ok(())
			}
			Err(failure) if failure.error.kind() == ErrorKind::NeedMoreInput => {
				// NVENC accepted the picture but has no output to retire its
				// input. The session is no longer safe to use.
				Err(self.end(failure, &input))
			}
			Err(failure) => {
				// The driver rejected the picture. Give up the mapping before
				// returning the ordinary call error.
				match unsafe { self.session.unmap(mapped) } {
					Ok(()) => Err(failure.into()),
					Err(unmap) => Err(self.end(unmap, &input)),
				}
			}
		}
	}

	/// Whether [`Self::submit`] would return [`Error::QueueFull`].
	#[must_use]
	pub fn is_full(&self) -> bool {
		self.in_flight.len() >= self.config.queue_depth.get()
	}

	/// Receive the oldest submitted picture, waiting for NVENC to finish it.
	///
	/// The bitstream is written into `out`, retaining its allocation for the
	/// next frame. The returned [`Arc`] is the exact input passed to `submit`.
	pub fn receive(&mut self, out: &mut Vec<u8>) -> Result<(Received, Arc<cuda::Buffer>), Error> {
		self.check_open()?;
		self.complete(out, true)?
			.ok_or_else(|| Error::Invalid("the encoder queue is empty".into()))
	}

	/// Try to receive the oldest submitted picture without waiting.
	///
	/// `Ok(None)` means no picture has completed yet, or that the queue is empty.
	pub fn try_receive(&mut self, out: &mut Vec<u8>) -> Result<Option<(Received, Arc<cuda::Buffer>)>, Error> {
		self.check_open()?;
		self.complete(out, false)
	}

	/// Send end-of-stream. Already submitted pictures remain available through
	/// [`Self::receive`] and [`Self::try_receive`] in FIFO order.
	pub fn flush(&mut self) -> Result<(), Error> {
		self.check_open()?;
		if self.flushed {
			return Ok(());
		}
		let mut params = NV_ENC_PIC_PARAMS {
			version: NV_ENC_PIC_PARAMS_VER,
			encodePicFlags: NV_ENC_PIC_FLAGS::NV_ENC_PIC_FLAG_EOS.0,
			..Default::default()
		};
		// SAFETY: no new input is attached to an EOS picture.
		self.session.check("NvEncEncodePicture", unsafe {
			(self.session.api.encode_picture)(self.session.raw(), &mut params)
		})?;
		self.flushed = true;
		Ok(())
	}

	fn complete(&mut self, out: &mut Vec<u8>, wait: bool) -> Result<Option<(Received, Arc<cuda::Buffer>)>, Error> {
		let Some(pending) = self.in_flight.front() else {
			return Ok(None);
		};
		let output = pending.output;
		let result = if wait {
			// SAFETY: the slot was accepted by NVENC and has not been read.
			unsafe { self.session.read(output, out) }
		} else {
			// SAFETY: as above. `doNotWait` leaves an unfinished slot untouched.
			match unsafe { self.session.try_read(output, out) } {
				Ok(Some(picture_type)) => Ok(picture_type),
				Ok(None) => return Ok(None),
				Err(error) => Err(error),
			}
		};
		let picture_type = match result {
			Ok(picture_type) => picture_type,
			Err(failure) => return Err(self.end_pending(failure)),
		};
		let pending = self.in_flight.pop_front().expect("front was inspected");
		// SAFETY: the lock has completed and the input mapping is no longer used.
		if let Err(failure) = unsafe { self.session.unmap(pending.mapped) } {
			pending.input.retire();
			mem::forget(pending.input);
			return Err(self.end_pending(failure));
		}
		let keyframe = picture_type == NV_ENC_PIC_TYPE::NV_ENC_PIC_TYPE_IDR;
		Ok(Some((Received { keyframe }, pending.input)))
	}

	/// End the session after a slot failure, retiring every input that the
	/// driver may still be accessing.
	fn end_pending(&mut self, failure: Failure) -> Error {
		let busy: Vec<_> = self
			.in_flight
			.drain(..)
			.map(|pending| {
				pending.input.retire();
				let input = pending.input.clone();
				// The driver can still be reading this allocation. Keep its owner alive forever.
				mem::forget(pending.input);
				input
			})
			.collect();
		for input in self
			.inputs
			.extract_if(.., |input| busy.iter().any(|pending| input.share.is_of(pending)))
		{
			mem::forget(input);
		}
		for input in self.inputs.drain(..) {
			input.release(&self.session);
		}
		// Keep the busy buffer owners alive for the driver, which may still access them.
		mem::forget(busy);
		let Failure { call, error } = failure.clone();
		self.ended = Some(failure);
		Error::Ended { call, error }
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
	pub fn set_bitrate(&mut self, bitrate: u32) -> Result<(), Error> {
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

	/// Refuse a retired buffer, or one the driver would read past the end of, misread, or not reach.
	fn check_input(&self, input: &cuda::Buffer) -> Result<(), Error> {
		// Queue CUDA dependencies on NVENC's configured input stream. The input Arc retained by a
		// pending slot keeps the event guard alive until the matching output is received.
		input
			.wait_stream(self.io_stream.raw())
			.map_err(|error| Error::Invalid(error.to_string()))?;
		input
			.check_usable()
			.map_err(|error| Error::Invalid(error.to_string()))?;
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
		Ok(())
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

	/// End the session over `failure`, while the driver may still read `input`: retire it, and leak its
	/// registration and memory.
	fn end(&mut self, failure: Failure, input: &cuda::Buffer) -> Error {
		input.retire();
		let busy: Vec<_> = self.inputs.extract_if(.., |busy| busy.share.is_of(input)).collect();
		busy.into_iter().for_each(mem::forget);
		if self.in_flight.is_empty() {
			for input in self.inputs.drain(..) {
				input.release(&self.session);
			}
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
		// Drain accepted pictures before tearing down a healthy session. This
		// lets NVENC finish, unmap each input, and release its registration. A
		// driver failure takes the conservative leak path below.
		let mut failed = self.ended.is_some();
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
		if !failed {
			failed = unsafe { (self.session.api.encode_picture)(self.session.raw(), &mut end_of_stream) }.0 != 0;
		}
		if !failed {
			let mut data = Vec::new();
			while let Some(pending) = self.in_flight.pop_front() {
				let read = unsafe { self.session.read(pending.output, &mut data) };
				let unmapped = read.is_ok() && unsafe { self.session.unmap(pending.mapped) }.is_ok();
				if !unmapped {
					pending.input.retire();
					mem::forget(pending.input);
					failed = true;
					break;
				}
			}
		}
		if failed {
			for pending in self.in_flight.drain(..) {
				pending.input.retire();
				mem::forget(pending.input);
			}
			for input in self.inputs.drain(..) {
				mem::forget(input);
			}
			return;
		}
		for input in self.inputs.drain(..) {
			input.release(&self.session);
		}
		if self.ended.is_none() {
			// SAFETY: no picture is in flight, and nothing uses the outputs again.
			for output in self.outputs.drain(..) {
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
		frameRateNum: config.framerate.numerator,
		frameRateDen: config.framerate.denominator,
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
mod test;
