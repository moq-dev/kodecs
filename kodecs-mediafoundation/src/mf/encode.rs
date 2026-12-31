use super::{Com, Lock, Mft, Step, Texture, events, media_type, memory, pack, sample, subtype, timestamp, win};
use crate::{
	Applied, Color, Config, EncodedFrame, Error, Mode, Nv12Frame, Profile, RateControl, nv12_len,
	policy::{self, Knob, Modes, Refusal, Timestamps},
};
use std::{ffi::c_void, num::NonZeroU32, ptr};
use windows::{
	Win32::{
		Foundation::{E_NOTIMPL, S_OK},
		Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D},
		Media::MediaFoundation::{
			CODECAPI_AVEncCommonBufferSize, CODECAPI_AVEncCommonMaxBitRate, CODECAPI_AVEncCommonMeanBitRate,
			CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVGOPSize, CODECAPI_AVEncVideoForceKeyFrame,
			CODECAPI_AVEncVideoMaxQP, CODECAPI_AVEncVideoMinQP, CODECAPI_AVLowLatencyMode, ICodecAPI, IMF2DBuffer,
			IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaEventGenerator, IMFMediaType, IMFSample,
			METransformDrainComplete, METransformHaveOutput, METransformNeedInput, MF_E_ATTRIBUTENOTFOUND,
			MF_E_NO_MORE_TYPES, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
			MF_MT_MPEG2_PROFILE, MF_MT_SUBTYPE, MF_MT_TRANSFER_FUNCTION, MF_MT_VIDEO_NOMINAL_RANGE,
			MF_MT_VIDEO_PRIMARIES, MF_MT_YUV_MATRIX, MF_TRANSFORM_ASYNC_UNLOCK, MFCreateDXGISurfaceBuffer,
			MFNominalRange_0_255, MFNominalRange_16_235, MFSampleExtension_DecodeTimestamp, MFT_CATEGORY_VIDEO_ENCODER,
			MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER, MFT_MESSAGE_COMMAND_DRAIN,
			MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
			MFVideoFormat_NV12, MFVideoInterlace_Progressive, MFVideoPrimaries_BT709, MFVideoPrimaries_SMPTE170M,
			MFVideoTransFunc_709, MFVideoTransferMatrix_BT601, MFVideoTransferMatrix_BT709,
			eAVEncCommonRateControlMode_CBR, eAVEncCommonRateControlMode_PeakConstrainedVBR, eAVEncH264VProfile_High,
			eAVEncH264VProfile_Main, eAVEncH265VProfile_Main_420_8,
		},
		System::{Com::CoTaskMemFree, Variant::VARIANT},
	},
	core::{GUID, Interface},
};

/// H.264 or H.265 encoder on a GPU vendor's MFT.
///
/// An MFT silent for ten seconds while a call waits on it fails that call with
/// [`Error::Driver`] and ends the session.
pub struct Encoder {
	mft: Mft,
	events: IMFMediaEventGenerator,
	codec_api: ICodecAPI,
	config: Config,
	applied: Applied,
	/// The least rate buffer this MFT may get.
	buffer_floor: NonZeroU32,
	/// The device textures must belong to, if opened for textures.
	device: Option<ID3D11Device>,
	timestamps: Timestamps,
	index: u64,
	/// Inputs the MFT has asked for and not been given. It may ask for several at
	/// once and stays silent until it gets them.
	requested: u32,
	restarted: bool,
	/// Whether this stream has a picture.
	fed: bool,
	ended: bool,
	_manager: Option<IMFDXGIDeviceManager>,
	_com: Com,
}

impl Encoder {
	/// Open an encoder for pictures in memory.
	///
	/// The session blocks, so open it on a thread of its own. Opening fails on a
	/// thread in a single-threaded COM apartment, such as a window's.
	pub fn open(config: &Config) -> Result<Self, Error> {
		Self::start(config, None)
	}

	/// Open an encoder for textures on `device`, which it reads without a copy.
	/// Turns on the device's multithread protection. The same threads apply as for
	/// [`open`](Self::open).
	pub fn open_d3d11(config: &Config, device: &ID3D11Device) -> Result<Self, Error> {
		Self::start(config, Some(device))
	}

	fn start(config: &Config, device: Option<&ID3D11Device>) -> Result<Self, Error> {
		config.validate()?;
		let com = Com::new()?;
		let (mft, (codec_api, applied, buffer_floor, manager)) = Mft::activate(
			MFT_CATEGORY_VIDEO_ENCODER,
			MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
			MFVideoFormat_NV12,
			subtype(config.profile.codec()),
			|mft| {
				// SAFETY: the MFT is live. Hardware MFTs refuse other calls until unlocked.
				unsafe {
					mft.GetAttributes()
						.and_then(|attributes| attributes.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1))
						.map_err(win("unlock the encoder"))?;
				}
				let codec_api = mft.cast::<ICodecAPI>().map_err(win("query ICodecAPI"))?;
				// Binding a device can reset the settings, so it comes first. The MFT reads
				// the settings when its output type is set, so those come next.
				let manager = device.map(|device| mft.bind(device)).transpose()?;
				let vendor = mft.vendor();
				let codec = config.profile.codec();
				let buffer_floor = policy::buffer_floor(vendor.as_deref(), codec, config.width, config.height);
				let applied = configure(&codec_api, config, buffer_floor)?;
				set_output_type(mft, config)?;
				let input = picture_type(&MFVideoFormat_NV12, config)?;
				// SAFETY: the MFT is live and takes its own reference to the media type.
				unsafe { mft.SetInputType(0, &input, 0) }.map_err(win("set encoder input type"))?;
				Ok((codec_api, applied, buffer_floor, manager))
			},
		)?;
		let events = mft
			.cast::<IMFMediaEventGenerator>()
			.map_err(win("query encoder events"))?;
		mft.message(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, "begin encoding")?;
		mft.message(MFT_MESSAGE_NOTIFY_START_OF_STREAM, "start encoding")?;
		Ok(Self {
			mft,
			events,
			codec_api,
			config: *config,
			applied,
			buffer_floor,
			device: device.cloned(),
			timestamps: Timestamps::default(),
			index: 0,
			requested: 0,
			restarted: false,
			fed: false,
			ended: false,
			_manager: manager,
			_com: com,
		})
	}

	/// The rate control the MFT accepted, at open or in the last
	/// [`set_bitrate`](Self::set_bitrate).
	pub fn applied(&self) -> Applied {
		self.applied
	}

	/// Hold the stream to another bitrate, in bits per second, from about the next
	/// picture. The mode stays the same.
	///
	/// Never asks for a keyframe or restarts the stream. A driver may still insert
	/// a keyframe of its own: Intel's H.265 MFT does at every change in
	/// [`Mode::PeakConstrainedVbr`], so there, change the bitrate sparingly.
	/// [`EncodedFrame::keyframe`] tells.
	///
	/// The rate buffer keeps its size unless the MFT says it can change while
	/// encoding, as [`applied`](Self::applied) reports. NVIDIA's cannot, which
	/// limits a session to about three times the bitrate it opened with.
	///
	/// # Errors
	///
	/// [`Error::Unsupported`] if the MFT cannot change its bitrate while encoding,
	/// ignores this one, or has a fixed rate buffer too small for it, and [`Error::Windows`] if it refuses it. Both keep the
	/// previous bitrate, and the session goes on unless the MFT also refuses to go
	/// back to it. Then, as after any failed operation, calls return
	/// [`Error::Ended`].
	pub fn set_bitrate(&mut self, bitrate: NonZeroU32) -> Result<(), Error> {
		if self.ended {
			return Err(Error::Ended);
		}
		if bitrate == self.applied.bitrate {
			return Ok(());
		}
		let api = &self.codec_api;
		let mean = modifiable(api, &CODECAPI_AVEncCommonMeanBitRate);
		let peak = match self.applied.mode {
			Mode::PeakConstrainedVbr => modifiable(api, &CODECAPI_AVEncCommonMaxBitRate),
			Mode::Cbr => mean,
		};
		// An MFT that cannot say has to show each change, so it must be readable.
		let fixed = |key, answer: Option<bool>| answer == Some(false) || (answer.is_none() && get(api, key).is_none());
		if fixed(&CODECAPI_AVEncCommonMeanBitRate, mean)
			|| (self.applied.mode == Mode::PeakConstrainedVbr && fixed(&CODECAPI_AVEncCommonMaxBitRate, peak))
		{
			return Err(Error::Unsupported("the MFT cannot change its bitrate while encoding"));
		}
		let resizable = modifiable(api, &CODECAPI_AVEncCommonBufferSize) == Some(true);
		let buffer = self.applied.buffer.filter(|_| resizable);
		if let Some(bytes) = self.applied.buffer
			&& !resizable
			&& !policy::holds_picture(bytes, bitrate, self.config.frame_rate)
		{
			return Err(Error::Unsupported(
				"the rate buffer is too small for this bitrate and the MFT cannot grow it while encoding",
			));
		}
		let writes = policy::retune(
			self.applied.mode,
			self.applied.bitrate,
			bitrate,
			buffer,
			self.config.frame_rate,
			self.buffer_floor,
		);
		policy::apply(&writes, |knob, value| {
			let (key, vouched, operation) = match knob {
				Knob::Mean => (&CODECAPI_AVEncCommonMeanBitRate, mean, "change mean bitrate"),
				Knob::Peak => (&CODECAPI_AVEncCommonMaxBitRate, peak, "change peak bitrate"),
				Knob::Buffer => (&CODECAPI_AVEncCommonBufferSize, Some(true), "change rate buffer"),
			};
			set(api, key, value.get(), operation).map_err(Refusal::Unchanged)?;
			// An MFT may accept a value and ignore it, so one that did not vouch
			// for the change has to show it.
			if vouched.is_none() && get(api, key) != Some(value.get()) {
				return Err(Refusal::Unknown(Error::Unsupported(
					"the MFT did not take the new bitrate",
				)));
			}
			Ok(())
		})
		.map_err(|refused| {
			self.ended = !refused.restored;
			refused.error
		})?;
		// A stream change sets the output type from the config again.
		let (RateControl::Capped(configured) | RateControl::Constant(configured)) = &mut self.config.rate_control;
		*configured = bitrate;
		self.applied.bitrate = bitrate;
		if let Some(write) = writes.iter().find(|write| write.knob == Knob::Buffer) {
			self.applied.buffer = Some(write.value);
		}
		Ok(())
	}

	/// Encode a picture from memory, returning every access unit now ready.
	///
	/// Waits for this picture unless the MFT asks for another first, in which case
	/// a later call or [`flush`](Self::flush) returns it. `timestamp` is returned
	/// unchanged. `keyframe` asks for a keyframe here.
	pub fn encode(&mut self, frame: Nv12Frame<'_>, timestamp: i64, keyframe: bool) -> Result<Vec<EncodedFrame>, Error> {
		frame.validate()?;
		self.check_size(frame.width, frame.height)?;
		if self.device.is_some() {
			return Err(Error::Invalid("this encoder was opened for textures"));
		}
		self.run(|encoder| {
			let len = nv12_len(frame.width.get(), frame.height.get())?;
			let buffer = memory(len, |out| policy::pack_nv12(frame, out))?;
			encoder.submit(&buffer, timestamp, keyframe)
		})
	}

	/// Encode a texture like [`encode`](Self::encode), without copying it. Do not
	/// write to it until its access unit is returned.
	pub fn encode_texture(
		&mut self,
		texture: &Texture,
		timestamp: i64,
		keyframe: bool,
	) -> Result<Vec<EncodedFrame>, Error> {
		self.check_size(texture.width(), texture.height())?;
		if self.device.as_ref() != Some(texture.device()) {
			return Err(Error::Invalid(
				"the texture is not on the device this encoder was opened on",
			));
		}
		self.run(|encoder| {
			// SAFETY: the texture is live, and the buffer takes its own reference.
			let buffer = unsafe {
				let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, texture.as_d3d11(), 0, false)
					.map_err(win("MFCreateDXGISurfaceBuffer"))?;
				let length = buffer
					.cast::<IMF2DBuffer>()
					.and_then(|buffer| buffer.GetContiguousLength())
					.map_err(win("GetContiguousLength"))?;
				buffer.SetCurrentLength(length).map_err(win("SetCurrentLength"))?;
				buffer
			};
			encoder.submit(&buffer, timestamp, keyframe)
		})
	}

	/// End the stream and return the access units still held. The next picture
	/// starts a new stream with a keyframe.
	pub fn flush(&mut self) -> Result<Vec<EncodedFrame>, Error> {
		self.run(|encoder| {
			let mut frames = Vec::new();
			// An MFT need not report draining a stream that never began.
			if !encoder.fed {
				return Ok(frames);
			}
			encoder
				.mft
				.message(MFT_MESSAGE_NOTIFY_END_OF_STREAM, "end the stream")?;
			encoder.mft.message(MFT_MESSAGE_COMMAND_DRAIN, "drain the encoder")?;
			while !encoder.wait(&mut frames)? {}
			// The drain stopped the MFT, and a new stream asks for input afresh.
			encoder
				.mft
				.message(MFT_MESSAGE_NOTIFY_START_OF_STREAM, "restart encoding")?;
			encoder.requested = 0;
			encoder.timestamps.clear();
			encoder.restarted = true;
			encoder.fed = false;
			Ok(frames)
		})
	}

	fn check_size(&self, width: NonZeroU32, height: NonZeroU32) -> Result<(), Error> {
		if (width, height) != (self.config.width, self.config.height) {
			return Err(Error::Invalid("the picture is not the configured size"));
		}
		Ok(())
	}

	/// A failure partway leaves the MFT in an unknown state, so it ends the session.
	fn run<T>(&mut self, operation: impl FnOnce(&mut Self) -> Result<T, Error>) -> Result<T, Error> {
		if std::mem::replace(&mut self.ended, true) {
			return Err(Error::Ended);
		}
		let output = operation(self)?;
		self.ended = false;
		Ok(output)
	}

	fn submit(&mut self, buffer: &IMFMediaBuffer, timestamp: i64, keyframe: bool) -> Result<Vec<EncodedFrame>, Error> {
		let mut frames = Vec::new();
		while self.requested == 0 {
			self.wait(&mut frames)?;
		}
		if keyframe || self.restarted {
			set(
				&self.codec_api,
				&CODECAPI_AVEncVideoForceKeyFrame,
				1u32,
				"force a keyframe",
			)?;
		}
		let time = self.config.frame_rate.timestamp(self.index)?;
		let duration = self.config.frame_rate.timestamp(self.index + 1)? - time;
		let sample = sample(buffer, time, duration, self.restarted)?;
		// SAFETY: the MFT is live and takes its own reference to the sample.
		unsafe { self.mft.ProcessInput(0, &sample, 0) }.map_err(win("submit a picture"))?;
		self.restarted = false;
		self.fed = true;
		self.requested -= 1;
		self.index += 1;
		self.timestamps.submit(time, timestamp);
		// An MFT that cannot finish this picture without another asks for one.
		while self.requested == 0 && self.timestamps.contains(time) {
			self.wait(&mut frames)?;
		}
		// Take whatever else is already queued.
		while let Some(event) = events::poll(&self.events)? {
			self.handle(&event, &mut frames)?;
		}
		Ok(frames)
	}

	/// Block for one event, reporting whether it completed a drain. Fails if the MFT
	/// stalls.
	fn wait(&mut self, frames: &mut Vec<EncodedFrame>) -> Result<bool, Error> {
		let event = events::wait(&self.events, events::STALL)?;
		self.handle(&event, frames)
	}

	fn handle(
		&mut self,
		event: &windows::Win32::Media::MediaFoundation::IMFMediaEvent,
		frames: &mut Vec<EncodedFrame>,
	) -> Result<bool, Error> {
		const NEED_INPUT: u32 = METransformNeedInput.0 as u32;
		const HAVE_OUTPUT: u32 = METransformHaveOutput.0 as u32;
		const DRAIN_COMPLETE: u32 = METransformDrainComplete.0 as u32;
		// SAFETY: the event is live.
		let kind = unsafe {
			event
				.GetStatus()
				.and_then(|status| status.ok())
				.map_err(win("encode asynchronously"))?;
			event.GetType().map_err(win("read encoder event"))?
		};
		match kind {
			NEED_INPUT => self.requested += 1,
			HAVE_OUTPUT => match self.mft.output()? {
				Step::Output(Some(sample)) => frames.push(self.encoded(&sample)?),
				// Accepting the revised format makes the MFT announce the output again.
				Step::StreamChange => renegotiate(&self.mft, &self.config)?,
				Step::Output(None) | Step::NeedInput => {}
			},
			DRAIN_COMPLETE => return Ok(true),
			_ => {}
		}
		Ok(false)
	}

	fn encoded(&mut self, sample: &IMFSample) -> Result<EncodedFrame, Error> {
		// SAFETY: the sample is live.
		let buffer = unsafe { sample.ConvertToContiguousBuffer() }.map_err(win("ConvertToContiguousBuffer"))?;
		let data = Lock::new(&buffer)?.read().to_vec();
		let timestamp = timestamp(&mut self.timestamps, sample)?;
		// SAFETY: the sample is live.
		let times = unsafe {
			sample
				.GetSampleTime()
				.ok()
				.zip(sample.GetUINT64(&MFSampleExtension_DecodeTimestamp).ok())
		};
		if let Some((shown, decoded)) = times {
			self.timestamps.prune(shown, decoded.cast_signed());
		}
		Ok(EncodedFrame {
			timestamp,
			// Hardware MFTs need not flag keyframes, so read the bitstream.
			keyframe: policy::is_keyframe(self.config.profile.codec(), &data)?,
			data,
		})
	}
}

/// Set the codec properties, returning the rate control that took effect.
fn configure(api: &ICodecAPI, config: &Config, buffer_floor: NonZeroU32) -> Result<Applied, Error> {
	let (RateControl::Capped(bitrate) | RateControl::Constant(bitrate)) = config.rate_control;
	let qp = |bound: Option<u8>, key| match bound {
		Some(qp) if supports(api, key) => policy::check_qp(qp, range(api, key)).map(|()| Some(qp)),
		_ => Ok(None),
	};
	let applied = Applied {
		mode: policy::select_mode(config.rate_control, modes(api))?,
		bitrate,
		buffer: supports(api, &CODECAPI_AVEncCommonBufferSize)
			.then(|| policy::buffer_bytes(bitrate, config.frame_rate, buffer_floor)),
		min_qp: qp(config.min_qp, &CODECAPI_AVEncVideoMinQP)?,
		max_qp: qp(config.max_qp, &CODECAPI_AVEncVideoMaxQP)?,
	};
	// Advisory: an MFT that delays or reorders pictures anyway is still handled.
	let _ = set(api, &CODECAPI_AVLowLatencyMode, true, "set low latency");
	if let Some(gop) = config.gop {
		set(api, &CODECAPI_AVEncMPVGOPSize, gop.get(), "set keyframe interval")?;
	}
	let mode = match applied.mode {
		Mode::PeakConstrainedVbr => eAVEncCommonRateControlMode_PeakConstrainedVBR,
		Mode::Cbr => eAVEncCommonRateControlMode_CBR,
	};
	set(
		api,
		&CODECAPI_AVEncCommonRateControlMode,
		mode.0 as u32,
		"set rate control mode",
	)?;
	// The mean may never pass the peak, so the peak goes first.
	if applied.mode == Mode::PeakConstrainedVbr {
		set(api, &CODECAPI_AVEncCommonMaxBitRate, bitrate.get(), "set peak bitrate")?;
	}
	set(api, &CODECAPI_AVEncCommonMeanBitRate, bitrate.get(), "set mean bitrate")?;
	if let Some(bytes) = applied.buffer {
		set(api, &CODECAPI_AVEncCommonBufferSize, bytes.get(), "set rate buffer")?;
	}
	if let Some(qp) = applied.min_qp {
		set(api, &CODECAPI_AVEncVideoMinQP, u32::from(qp), "set minimum QP")?;
	}
	if let Some(qp) = applied.max_qp {
		set(api, &CODECAPI_AVEncVideoMaxQP, u32::from(qp), "set maximum QP")?;
	}
	Ok(applied)
}

fn set(api: &ICodecAPI, key: &GUID, value: impl Into<VARIANT>, operation: &'static str) -> Result<(), Error> {
	// SAFETY: the MFT copies the value before returning.
	unsafe { api.SetValue(key, &value.into()) }.map_err(win(operation))
}

/// Only `S_OK` means yes. The binding's `Result` would also accept `S_FALSE`.
fn supports(api: &ICodecAPI, key: &GUID) -> bool {
	// SAFETY: calls the live interface's own vtable entry with a live GUID.
	unsafe { (Interface::vtable(api).IsSupported)(Interface::as_raw(api), key) == S_OK }
}

/// Whether `key` can change now, or `None` from an MFT that does not implement
/// the question, as NVIDIA's do not. Like [`supports`], only `S_OK` means yes.
fn modifiable(api: &ICodecAPI, key: &GUID) -> Option<bool> {
	// SAFETY: calls the live interface's own vtable entry with a live GUID.
	let answer = unsafe { (Interface::vtable(api).IsModifiable)(Interface::as_raw(api), key) };
	(answer != E_NOTIMPL).then_some(answer == S_OK)
}

/// The value the MFT reports for `key`, if it does.
fn get(api: &ICodecAPI, key: &GUID) -> Option<u32> {
	// SAFETY: the interface and GUID are live, and the VARIANT clears itself on drop.
	u32::try_from(&unsafe { api.GetValue(key) }.ok()?).ok()
}

/// The range the MFT advertises for `key`, if it does.
fn range(api: &ICodecAPI, key: &GUID) -> Option<(u32, u32)> {
	let (mut min, mut max, mut step) = (VARIANT::default(), VARIANT::default(), VARIANT::default());
	// SAFETY: the out pointers are live, and each VARIANT clears itself on drop.
	unsafe { api.GetParameterRange(key, &mut min, &mut max, &mut step) }.ok()?;
	Some((u32::try_from(&min).ok()?, u32::try_from(&max).ok()?))
}

/// The rate-control modes the MFT lists, or `None` if it lists nothing.
fn modes(api: &ICodecAPI) -> Option<Modes> {
	let mut modes = Modes::default();
	let mut values: *mut VARIANT = ptr::null_mut();
	let mut count = 0;
	// SAFETY: the out pointers are live.
	let listed = unsafe { api.GetParameterValues(&CODECAPI_AVEncCommonRateControlMode, &mut values, &mut count) };
	if listed.is_err() || values.is_null() {
		return None;
	}
	for index in 0..count as usize {
		// SAFETY: the MFT returned `count` owned VARIANTs. Reading each once moves
		// it out, and it clears itself on drop.
		let mode = u32::try_from(&unsafe { values.add(index).read() });
		modes.peak_constrained_vbr |= mode == Ok(eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32);
		modes.cbr |= mode == Ok(eAVEncCommonRateControlMode_CBR.0 as u32);
	}
	// SAFETY: the values were moved out, leaving only the task allocation.
	unsafe { CoTaskMemFree(Some(values.cast::<c_void>())) };
	(count > 0).then_some(modes)
}

/// The attributes the input and output types share.
fn picture_type(subtype: &GUID, config: &Config) -> Result<IMFMediaType, Error> {
	let media = media_type(subtype, config.width.get(), config.height.get())?;
	describe(&media, config)?;
	Ok(media)
}

/// Set the attributes besides the size that the input and output types share.
fn describe(media: &IMFMediaType, config: &Config) -> Result<(), Error> {
	let rate = config.frame_rate;
	let (primaries, matrix) = match config.color {
		Color::Bt709 => (MFVideoPrimaries_BT709, MFVideoTransferMatrix_BT709),
		Color::Smpte170m => (MFVideoPrimaries_SMPTE170M, MFVideoTransferMatrix_BT601),
	};
	let range = if config.full_range {
		MFNominalRange_0_255
	} else {
		MFNominalRange_16_235
	};
	// SAFETY: the media type is live and copies each attribute.
	unsafe {
		media
			.SetUINT64(&MF_MT_FRAME_RATE, pack(rate.numerator.get(), rate.denominator.get()))
			.map_err(win("set frame rate"))?;
		for (key, value) in [
			(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0),
			(&MF_MT_VIDEO_PRIMARIES, primaries.0),
			(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0),
			(&MF_MT_YUV_MATRIX, matrix.0),
			(&MF_MT_VIDEO_NOMINAL_RANGE, range.0),
		] {
			media
				.SetUINT32(key, value as u32)
				.map_err(win("describe the picture"))?;
		}
	}
	Ok(())
}

fn set_output_type(mft: &Mft, config: &Config) -> Result<(), Error> {
	accept(mft, &picture_type(&subtype(config.profile.codec()), config)?, config)
}

/// Accept the output type the MFT offers after a stream change, with the config's
/// settings over its own. What only the MFT sets, such as its sequence header, stays.
pub(super) fn renegotiate(mft: &Mft, config: &Config) -> Result<(), Error> {
	for index in 0.. {
		// SAFETY: the MFT is live.
		let media = match unsafe { mft.GetOutputAvailableType(0, index) } {
			Ok(media) => media,
			// It keeps no list, so the caller has to know the type.
			Err(error) if error.code() == E_NOTIMPL => return set_output_type(mft, config),
			Err(error) if error.code() == MF_E_NO_MORE_TYPES => break,
			Err(error) => return Err(win("GetOutputAvailableType")(error)),
		};
		// SAFETY: the media type is live.
		if unsafe { media.GetGUID(&MF_MT_SUBTYPE) }.map_err(win("read encoder subtype"))?
			!= subtype(config.profile.codec())
		{
			continue;
		}
		let configured = pack(config.width.get(), config.height.get());
		// SAFETY: as above. An encoder may offer a type that leaves the size open.
		match unsafe { media.GetUINT64(&MF_MT_FRAME_SIZE) } {
			Ok(size) if size == configured => {}
			Ok(_) => continue,
			Err(error) if error.code() == MF_E_ATTRIBUTENOTFOUND => {
				// SAFETY: as above.
				unsafe { media.SetUINT64(&MF_MT_FRAME_SIZE, configured) }.map_err(win("set frame size"))?;
			}
			Err(error) => return Err(win("read encoder frame size")(error)),
		}
		describe(&media, config)?;
		return accept(mft, &media, config);
	}
	Err(Error::Driver(
		"the encoder no longer offers its codec at the configured size",
	))
}

/// Set `media` as the output type with the config's bitrate and profile.
fn accept(mft: &Mft, media: &IMFMediaType, config: &Config) -> Result<(), Error> {
	let (RateControl::Capped(bitrate) | RateControl::Constant(bitrate)) = config.rate_control;
	let profile = match config.profile {
		Profile::H264Main => eAVEncH264VProfile_Main.0,
		Profile::H264High => eAVEncH264VProfile_High.0,
		Profile::H265Main => eAVEncH265VProfile_Main_420_8.0,
	};
	// SAFETY: the media type and MFT are live, and the MFT takes its own reference.
	unsafe {
		media
			.SetUINT32(&MF_MT_AVG_BITRATE, bitrate.get())
			.map_err(win("set average bitrate"))?;
		media
			.SetUINT32(&MF_MT_MPEG2_PROFILE, profile as u32)
			.map_err(win("set profile"))?;
		mft.SetOutputType(0, media, 0).map_err(win("set encoder output type"))
	}
}
