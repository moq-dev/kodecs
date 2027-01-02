//! The body of the `nvenc_session` fuzz target: a script of up to three encoders open at once and the
//! buffers they share, with driver failures, and a model of what each call should return.

use std::{
	collections::{HashSet, VecDeque},
	num::NonZeroUsize,
	ops::ControlFlow,
};

use super::{
	mock::{API, driver},
	*,
};
use crate::{
	cuda::{Pinned, mock::Mock},
	fuzz::Bytes,
	sys::nvEncodeAPI::{
		NV_ENC_AV1_PROFILE_MAIN_GUID, NV_ENC_CODEC_AV1_GUID, NV_ENC_CODEC_H264_GUID, NV_ENC_CODEC_HEVC_GUID,
		NV_ENC_PARAMS_RC_MODE, NVENCSTATUS,
	},
};

/// The driver calls a script can fail. `eos` and `destroy_output` are absent as their status
/// goes nowhere.
const DRIVER_CALLS: [&str; 18] = [
	"open",
	"caps",
	"preset",
	"initialize",
	"create_output",
	"register",
	"map",
	"encode",
	"lock",
	"unlock",
	"unmap",
	"unregister",
	"reconfigure",
	"destroy_encoder",
	"guid_count",
	"guids",
	"profile_count",
	"profiles",
];

/// The CUDA calls a script can fail.
const DEVICE_CALLS: [&str; 8] = [
	"bind",
	"alloc_host",
	"copy",
	"create_event",
	"record_event",
	"synchronize_event",
	"wait_event",
	"copy_async",
];

const STATUSES: [NVENCSTATUS; 6] = [
	NVENCSTATUS::NV_ENC_ERR_GENERIC,
	NVENCSTATUS::NV_ENC_ERR_NEED_MORE_INPUT,
	NVENCSTATUS::NV_ENC_ERR_ENCODER_BUSY,
	NVENCSTATUS::NV_ENC_ERR_LOCK_BUSY,
	NVENCSTATUS::NV_ENC_ERR_INVALID_PARAM,
	NVENCSTATUS::NV_ENC_ERR_OUT_OF_MEMORY,
];

/// The most steps one input takes, so that a long one does not slow the search.
const MAX_STEPS: usize = 256;

/// The size limits a GPU with any reports. The minimums round up to even.
const LIMITS: [(NV_ENC_CAPS, i32); 4] = [
	(NV_ENC_CAPS::NV_ENC_CAPS_WIDTH_MIN, 33),
	(NV_ENC_CAPS::NV_ENC_CAPS_HEIGHT_MIN, 17),
	(NV_ENC_CAPS::NV_ENC_CAPS_WIDTH_MAX, 128),
	(NV_ENC_CAPS::NV_ENC_CAPS_HEIGHT_MAX, 96),
];

pub(crate) fn run(data: &[u8]) -> usize {
	driver(|driver| *driver = Default::default());
	let mut fuzz = Fuzz {
		input: Bytes::new(data),
		device: Mock::fuzz(),
		other: Mock::other(),
		encoders: [const { None }; 3],
		buffers: Vec::new(),
		uploaded: [false; 4],
		pinned: Vec::new(),
		out: Vec::new(),
		faulted: false,
		pictures: 0,
	};
	for _ in 0..4 {
		let buffer = fuzz.device.wrap(Size::new(64, 32), 64, vec![0; 64 * 48]);
		fuzz.buffers.push(Arc::new(buffer));
	}
	for _ in 0..MAX_STEPS {
		if fuzz.step().is_break() {
			break;
		}
	}
	fuzz.finish()
}

struct Fuzz<'a> {
	input: Bytes<'a>,
	device: Arc<Mock>,
	/// A device in another context.
	other: Arc<Mock>,
	encoders: [Option<Model>; 3],
	buffers: Vec<Arc<cuda::Buffer>>,
	/// Whether each buffer has a queued copy, which lasts as long as `pinned`.
	uploaded: [bool; 4],
	/// Pinned memory that queued copies may still read.
	pinned: Vec<Pinned>,
	/// What every encoder appends to.
	out: Vec<u8>,
	/// Whether anything was told to fail, which excuses errors and leaks.
	faulted: bool,
	pictures: usize,
}

/// An encoder, and what it should hold.
struct Model {
	encoder: Encoder,
	config: Config,
	/// Oldest first.
	queue: VecDeque<Queued>,
	ended: bool,
	/// Whether a flush failed partway, so the end of the queue may be lost.
	partial: bool,
}

struct Queued {
	/// Which buffer it is, compared but never followed.
	input: *const cuda::Buffer,
	/// The bytes a flush read, and whether it is a keyframe.
	finished: Option<(Vec<u8>, bool)>,
}

/// What an output lock returns now.
fn picture() -> (Vec<u8>, bool) {
	driver(|driver| {
		let (data, kind) = &driver.picture;
		(
			data.clone().unwrap_or_default(),
			*kind == NV_ENC_PIC_TYPE::NV_ENC_PIC_TYPE_IDR,
		)
	})
}

impl Fuzz<'_> {
	/// Runs what the low four bits of the next byte pick, on the encoder bits 4-5 name and the buffer
	/// bits 6-7 do.
	fn step(&mut self) -> ControlFlow<()> {
		let Some(byte) = self.input.next() else {
			return ControlFlow::Break(());
		};
		let slot = usize::from((byte >> 4) & 3) % self.encoders.len();
		let index = usize::from(byte >> 6);
		match byte & 15 {
			0 => self.encoders[slot] = None,
			1 => self.open(slot),
			2 | 3 => self.submit(slot, index, Force::None),
			4 => self.submit(slot, index, Force::Idr),
			5..=7 => self.receive(slot),
			8 => self.flush(slot),
			9 => self.set_bitrate(slot),
			10 => self.replace(index),
			11 => self.upload(index),
			12 => {
				let (length, kind) = (index * 3, slot);
				let data = (0..length).map(|_| self.input.byte()).collect();
				let kind = [
					NV_ENC_PIC_TYPE::NV_ENC_PIC_TYPE_P,
					NV_ENC_PIC_TYPE::NV_ENC_PIC_TYPE_IDR,
					NV_ENC_PIC_TYPE(0x7fff_0000),
				][kind];
				driver(|driver| driver.picture = (Some(data), kind));
			}
			13 => {
				self.faulted = true;
				driver(|driver| driver.picture.0 = None);
			}
			_ => self.fault(),
		}
		ControlFlow::Continue(())
	}

	/// Fails a coming call. Bits 0-3 of the next byte pick it (with bit 6 of the status byte
	/// selecting `profile_count`/`profiles` for slots 14..=15), bit 4 says it is a CUDA one, and
	/// otherwise bits 5-7 how many of the same name succeed first.
	fn fault(&mut self) {
		self.faulted = true;
		let byte = self.input.byte();
		let call = usize::from(byte & 15);
		if byte & 16 != 0 {
			self.device.refuse(DEVICE_CALLS[call % DEVICE_CALLS.len()]);
			return;
		}
		let status_byte = self.input.byte();
		let index = if call >= 14 && status_byte & 64 != 0 {
			call + 2
		} else {
			call
		};
		let call = DRIVER_CALLS[index];
		let status = STATUSES[usize::from(status_byte) % STATUSES.len()];
		driver(|driver| {
			driver.partial_open = !driver.partial_open;
			driver.fail_after = Some(((byte >> 5).into(), call, status));
		});
	}

	/// Opens an encoder over the last in its slot, if any.
	fn open(&mut self, slot: usize) {
		self.encoders[slot] = None;
		let size = Size::new(self.input.byte().into(), self.input.byte().into());
		let flags = self.input.byte();
		// High nibble 0..=8 picks H.264/H.265 with depth 1..=9 (one past MAX_QUEUE_DEPTH);
		// 9..=15 picks AV1 with depths spanning 1..=8 and 9.
		let high_nibble = flags >> 4;
		let is_av1 = high_nibble >= 9;
		let codec = if is_av1 {
			Codec::Av1
		} else {
			match flags & 3 {
				0 => Codec::H265,
				1 => Codec::H264(Profile::Baseline),
				2 => Codec::H264(Profile::Main),
				_ => Codec::H264(Profile::High),
			}
		};
		let av1_missing_codec = is_av1 && (flags & 1 != 0);
		let av1_missing_profile = is_av1 && (flags & 2 != 0);
		let limited = flags & 4 != 0;
		let bits = self.rate();
		let buffer = self.rate();
		let rate = match flags & 8 {
			0 => Rate::Constant { bitrate: bits, buffer },
			_ => Rate::Quality {
				level: QualityLevel::new(30).unwrap(),
				bitrate: bits,
				buffer,
			},
		};
		let framerate = Framerate::new(self.rate(), NonZeroU32::MIN);
		let mut config = Config::new(codec, size, framerate, rate, Color::infer(size.height));
		let depth = if is_av1 {
			[1, 2, 3, 4, 6, 8, MAX_QUEUE_DEPTH + 1][usize::from(high_nibble - 9)]
		} else {
			usize::from(high_nibble) + 1
		};
		config.queue_depth = NonZeroUsize::new(depth).unwrap();

		let (low, high) = match limited {
			true => (Size::new(34, 18), Size::new(128, 96)),
			false => (Size::new(2, 2), Size::new(u32::MAX, u32::MAX)),
		};
		let supported = !av1_missing_codec && !av1_missing_profile;
		let config_valid = size.width != 0
			&& size.height != 0
			&& size.width.is_multiple_of(2)
			&& size.height.is_multiple_of(2)
			&& config.queue_depth.get() <= MAX_QUEUE_DEPTH;
		let valid = config_valid
			&& supported
			&& (low.width..=high.width).contains(&size.width)
			&& (low.height..=high.height).contains(&size.height);
		driver(|driver| {
			driver.caps = if limited { LIMITS.to_vec() } else { Vec::new() };
			driver.encode_guids = if av1_missing_codec {
				vec![NV_ENC_CODEC_H264_GUID, NV_ENC_CODEC_HEVC_GUID]
			} else {
				vec![NV_ENC_CODEC_H264_GUID, NV_ENC_CODEC_HEVC_GUID, NV_ENC_CODEC_AV1_GUID]
			};
			if let Some((_, profiles)) = driver
				.profile_guids
				.iter_mut()
				.find(|(guid, _)| *guid == NV_ENC_CODEC_AV1_GUID)
			{
				*profiles = if av1_missing_profile {
					Vec::new()
				} else {
					vec![NV_ENC_AV1_PROFILE_MAIN_GUID]
				};
			}
		});
		match Encoder::with_driver(&API, self.device.shared(), &config) {
			Ok(encoder) => {
				assert!(valid, "opened {config:?}");
				assert_settings(&config, bits);
				self.encoders[slot] = Some(Model {
					encoder,
					config,
					queue: VecDeque::new(),
					ended: false,
					partial: false,
				});
			}
			Err(error) => {
				if config_valid && !supported && !self.faulted {
					assert!(matches!(error, Error::Unsupported(_)), "expected Unsupported: {error}");
				}
				assert!(!valid || self.faulted, "refused {config:?}: {error}");
			}
		}
	}

	/// Reads a nonzero number of any magnitude: a shift, then a byte.
	fn rate(&mut self) -> NonZeroU32 {
		let shift = self.input.byte() % 25;
		NonZeroU32::new(u32::from(self.input.byte()) << shift).unwrap_or(NonZeroU32::MIN)
	}

	fn submit(&mut self, slot: usize, index: usize, force: Force) {
		let Some(model) = &mut self.encoders[slot] else {
			return;
		};
		let input = &self.buffers[index];
		let full = model.queue.len() >= model.config.queue_depth.get();
		if !model.ended {
			assert_eq!(model.encoder.is_full(), full);
		}
		let size = model.config.size;
		let valid = input.width() >= size.width
			&& input.height() >= size.height
			&& input.pitch().is_multiple_of(4)
			&& input.context() == self.device.context()
			&& model.queue.iter().all(|queued| queued.input != Arc::as_ptr(input));

		cuda::lock(&self.device.memory).ordered.clear();
		let result = model.encoder.submit(input.clone(), force);
		match &result {
			Ok(()) => {
				assert!(!model.ended && !full && valid, "took a picture it could not");
				assert!(input.check_usable().is_ok(), "took a retired buffer");
				let ordered = !cuda::lock(&self.device.memory).ordered.is_empty();
				assert_eq!(ordered, self.uploaded[index], "an encode must wait for a queued copy");
				let flags = driver(|driver| driver.flags.pop());
				let forced = flags.is_some_and(|flags| flags & NV_ENC_PIC_FLAGS::NV_ENC_PIC_FLAG_FORCEIDR.0 != 0);
				assert_eq!(forced, force == Force::Idr);
				model.queue.push_back(Queued {
					input: Arc::as_ptr(input),
					finished: None,
				});
			}
			Err(Error::Ended { .. }) => {
				assert!(self.faulted);
				if !model.ended {
					assert!(!full && valid);
					model.end();
					assert!(input.check_usable().is_err(), "a lost picture's buffer stays usable");
				}
			}
			Err(Error::QueueFull) => assert!(!model.ended && full),
			Err(error) => {
				assert!(!model.ended && !full);
				assert!(!valid || self.faulted, "refused a picture: {error}");
			}
		}
	}

	fn receive(&mut self, slot: usize) {
		let Some(model) = &mut self.encoders[slot] else {
			return;
		};
		let start = self.out.len();
		let before = self.out.clone();
		let result = model.encoder.receive(&mut self.out);
		assert!(self.out.starts_with(&before), "overwrote the caller's bytes");
		match result {
			Ok(Some(encoded)) => {
				let queued = model.queue.pop_front().expect("a picture nobody submitted");
				assert_eq!(Arc::as_ptr(&encoded.input), queued.input, "pictures out of order");
				assert!(queued.finished.is_some() || !model.ended, "a lost picture came back");
				let (data, keyframe) = queued.finished.unwrap_or_else(picture);
				assert_eq!((&self.out[start..], encoded.keyframe), (&data[..], keyframe));
				self.pictures += 1;
			}
			Ok(None) => assert!(model.queue.is_empty() && !model.ended, "a picture went missing"),
			Err(error) => {
				assert!(matches!(error, Error::Ended { .. }), "{error}");
				assert!(self.faulted, "{error}");
				assert_eq!(self.out.len(), start, "a failure left bytes");
				let finished = model.queue.front().is_some_and(|queued| queued.finished.is_some());
				assert!(!finished || model.partial, "lost a finished picture");
				if !model.ended {
					let lost: Vec<_> = model.queue.iter().map(|queued| queued.input).collect();
					for buffer in &self.buffers {
						if lost.contains(&Arc::as_ptr(buffer)) {
							assert!(buffer.check_usable().is_err(), "a lost picture's buffer stays usable");
						}
					}
				}
				model.queue.clear();
				model.ended = true;
			}
		}
		// Each call's bytes are checked, so keep only enough to see an overwrite.
		self.out.truncate(8);
	}

	fn flush(&mut self, slot: usize) {
		let Some(model) = &mut self.encoders[slot] else {
			return;
		};
		let result = model.encoder.flush();
		if model.ended {
			assert!(matches!(result, Err(Error::Ended { .. })), "{result:?}");
			return;
		}
		if let Err(error) = &result {
			assert!(self.faulted && matches!(error, Error::Ended { .. }), "{error}");
			// Those it read before the failure are left, however many those are.
			(model.ended, model.partial) = (true, true);
		}
		for queued in &mut model.queue {
			queued.finished.get_or_insert_with(picture);
		}
	}

	fn set_bitrate(&mut self, slot: usize) {
		let bitrate = self.rate();
		let Some(model) = &mut self.encoders[slot] else {
			return;
		};
		let (Rate::Constant {
			bitrate: opened,
			buffer,
		}
		| Rate::Quality {
			bitrate: opened,
			buffer,
			..
		}) = model.config.rate;
		let scaled = u128::from(buffer.get()) * u128::from(bitrate.get()) / u128::from(opened.get());
		let valid = (1..=u128::from(u32::MAX)).contains(&scaled);
		match model.encoder.set_bitrate(bitrate) {
			Ok(()) => {
				assert!(!model.ended && valid);
				let settings = assert_settings(&model.config, bitrate);
				assert_eq!(u128::from(settings.rcParams.vbvBufferSize), scaled);
			}
			Err(Error::Ended { .. }) => assert!(model.ended),
			Err(error) => assert!(!model.ended && (!valid || self.faulted), "{error}"),
		}
	}

	/// Lets go of a buffer, which encoders may still hold, for one of another size, pitch, or context.
	fn replace(&mut self, index: usize) {
		let side = |byte: u8| (u32::from(byte % 80) + 1) * 2;
		let size = Size::new(side(self.input.byte()), side(self.input.byte()));
		let flags = self.input.byte();
		let pitch = size.width + u32::from(flags & 15);
		let device = if flags & 0xf0 == 0xf0 {
			&self.other
		} else {
			&self.device
		};
		let bytes = vec![0; pitch as usize * size.height as usize * 3 / 2];
		self.buffers[index] = Arc::new(device.wrap(size, pitch, bytes));
		self.uploaded[index] = false;
	}

	/// Queues a copy into a buffer nothing else shares, which an encode must then wait for.
	fn upload(&mut self, index: usize) {
		let Some(buffer) = Arc::get_mut(&mut self.buffers[index]) else {
			return;
		};
		let host = match Pinned::with_device(self.device.shared(), buffer.size()) {
			Ok(host) => host,
			Err(error) => {
				assert!(self.faulted, "{error}");
				return;
			}
		};
		match buffer.upload_pinned(&host) {
			Ok(()) => self.uploaded[index] = true,
			Err(error) => {
				let foreign = buffer.context() != self.device.context();
				assert!(foreign || self.faulted, "{error}");
				// It finished the earlier copy before it failed.
				self.uploaded[index] = false;
			}
		}
		self.pinned.push(host);
	}

	fn finish(mut self) -> usize {
		self.encoders = [const { None }; 3];
		self.buffers.clear();
		self.pinned.clear();
		driver(|driver| {
			let mut seen = HashSet::new();
			assert!(
				driver.destroyed.iter().all(|session| seen.insert(*session)),
				"destroyed a session twice"
			);
			if !self.faulted {
				let opened = driver.calls.iter().filter(|call| **call == "open").count();
				assert_eq!(driver.destroyed.len(), opened, "a session stayed open");
				assert!(driver.is_idle(), "the driver has pictures left");
			}
		});
		if !self.faulted {
			self.device.assert_released();
			self.other.assert_released();
		}
		// SAFETY: `pinned` held the only pinned memory.
		unsafe {
			self.device.scrap();
			self.other.scrap();
		}
		self.pictures
	}
}

impl Model {
	/// The encoder ended, which loses every picture it had not finished.
	fn end(&mut self) {
		self.ended = true;
		self.queue.retain(|queued| queued.finished.is_some());
	}
}

/// Checks what the driver was last told to encode, at `bitrate`, and returns it.
fn assert_settings(config: &Config, bitrate: NonZeroU32) -> NV_ENC_CONFIG {
	let (params, settings) = driver(|driver| driver.settings.pop()).expect("no settings");
	assert_eq!(
		(params.encodeWidth, params.encodeHeight),
		(config.size.width, config.size.height)
	);
	assert_eq!(params.frameRateNum, config.framerate.numerator.get());
	assert_eq!(params.encodeGUID, config.codec.guid());
	assert_eq!(settings.profileGUID, config.codec.profile());
	// Either would make the driver hold pictures.
	assert_eq!((settings.frameIntervalP, settings.rcParams.enableLookahead()), (1, 0));
	if config.codec == Codec::Av1 {
		assert_eq!(
			(params.darWidth, params.darHeight),
			(config.size.width, config.size.height)
		);
		// SAFETY: AV1 sessions populate the AV1 codec config arm.
		let av1 = unsafe { settings.encodeCodecConfig.av1Config };
		assert_eq!(
			av1.level,
			crate::sys::nvEncodeAPI::NV_ENC_LEVEL::NV_ENC_LEVEL_AV1_AUTOSELECT.0
		);
		assert_eq!(av1.outputAnnexBFormat(), 0);
		assert_eq!(av1.disableSeqHdr(), 0);
		assert_eq!(av1.repeatSeqHdr(), 1);
		assert_eq!(av1.enableIntraRefresh(), 0);
		assert_eq!(av1.chromaFormatIDC(), 1);
		assert_eq!(av1.inputPixelBitDepthMinus8(), 0);
		assert_eq!(av1.pixelBitDepthMinus8(), 0);
		assert_eq!(av1.idrPeriod, settings.gopLength);
	}
	let rc = &settings.rcParams;
	match config.rate {
		Rate::Constant { .. } => {
			assert_eq!(rc.rateControlMode, NV_ENC_PARAMS_RC_MODE::NV_ENC_PARAMS_RC_CBR);
			assert_eq!(rc.averageBitRate, bitrate.get());
		}
		Rate::Quality { .. } => {
			assert_eq!(rc.rateControlMode, NV_ENC_PARAMS_RC_MODE::NV_ENC_PARAMS_RC_VBR);
			assert_eq!((rc.averageBitRate, rc.maxBitRate), (0, bitrate.get()));
		}
	}
	settings
}

/// Scripts for [`run`]. An `open` is its step, the size, the flags, then the bitrate, the buffer, and the
/// framerate as a shift and a byte each. The flags `0x23` ask for H.264 High and three pictures.
pub(crate) const SEEDS: &[(&str, &[u8])] = &[
	// Fill a queue of three, flush, and receive in order.
	(
		"queued",
		&[
			0x01, 64, 32, 0x23, 10, 100, 8, 100, 0, 30, 0x02, 0x44, 0x82, 0xc2, 0x05, 0x08, 0x05, 0x05, 0x05,
		],
	),
	// A bitrate change between pictures, and one whose buffer is too large.
	(
		"bitrate",
		&[
			0x01, 64, 32, 0x08, 10, 100, 8, 100, 0, 30, 0x02, 0x09, 9, 200, 0x05, 0x09, 24, 255, 0x02, 0x05,
		],
	),
	// Two encoders sharing one buffer, the first closing before the other, which parks its session.
	(
		"shared",
		&[
			0x01, 64, 32, 0x23, 10, 100, 8, 100, 0, 30, 0x11, 32, 16, 0x20, 10, 50, 8, 50, 0, 30, 0x02, 0x12, 0x05,
			0x00, 0x15, 0x10,
		],
	),
	// A keyframe from an uploaded buffer, then a buffer that is too small.
	(
		"uploaded",
		&[
			0x01, 64, 32, 0x03, 10, 100, 8, 100, 0, 30, 0x5c, 0, 0, 1, 0x0b, 0x04, 0x05, 0x4a, 1, 1, 0, 0x42,
		],
	),
	// The second of three pictures cannot be read, which ends the encoder after the first.
	(
		"unread",
		&[
			0x01, 64, 32, 0x23, 10, 100, 8, 100, 0, 30, 0x02, 0x42, 0x82, 0x0e, 0x28, 0, 0x08, 0x05, 0x05, 0x02,
		],
	),
	// An encode the driver refuses, then one it keeps, which ends the encoder.
	(
		"unencoded",
		&[
			0x01, 64, 32, 0x23, 10, 100, 8, 100, 0, 30, 0x0e, 0x07, 2, 0x02, 0x02, 0x05, 0x0e, 0x07, 1, 0x02, 0x05,
		],
	),
	// A GPU with size limits refuses a small picture.
	(
		"limited",
		&[
			0x01, 32, 16, 0x07, 0, 1, 0, 1, 0, 1, 0x01, 64, 32, 0x07, 0, 1, 0, 1, 0, 1, 0x02, 0x05,
		],
	),
	// An AV1 session with queue depth 2, a forced keyframe, and a dynamic bitrate change.
	(
		"av1",
		&[
			0x01, 64, 32, 0xa0, 10, 100, 8, 100, 0, 30, 0x02, 0x44, 0x09, 9, 200, 0x05, 0x05,
		],
	),
	// Odd-size AV1 rejected as Invalid before GUID probing, then pre-Ada GPU without AV1 codec
	// GUID, missing AV1 profile GUID, and finally a supported Ada AV1 open.
	(
		"av1_pre_ada",
		&[
			0x01, 63, 32, 0x91, 10, 100, 8, 100, 0, 30, 0x01, 64, 32, 0x91, 10, 100, 8, 100, 0, 30, 0x01, 64, 32, 0x92,
			10, 100, 8, 100, 0, 30, 0x01, 64, 32, 0x90, 10, 100, 8, 100, 0, 30, 0x04, 0x05,
		],
	),
];
