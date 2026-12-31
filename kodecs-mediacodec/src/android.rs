//! Private Android NDK shell.
//!
//! The `ndk` wrappers own the native handles and make the calls. This module adds
//! only what they leave out: the thread-safety of those handles. Every buffer slot
//! taken from a codec goes back to it before an error is returned.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::num::NonZeroU32;
use std::ptr::NonNull;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use ndk::hardware_buffer::HardwareBufferUsage;
use ndk::media::image_reader::{AcquireResult, Image, ImageFormat, ImageReader};
use ndk::media::media_codec::{
	DequeuedInputBufferResult, DequeuedOutputBufferInfoResult, InputBuffer, MediaCodec, MediaCodecDirection,
	OutputBuffer,
};
use ndk::media::media_format::MediaFormat;
use ndk::media_error::MediaError;

use crate::decode::HardwareFrame;
use crate::encode::I420;
use crate::picture::{self, Layout, Plane, Window};
use crate::state::{Drained, EncoderState, STUCK, Stall};
use crate::{Config, DecodedFrame, EncodedFrame, Error, Range, Timestamp, Transfer};

/// One wait for an input buffer, between collections of the output that frees one.
const INPUT_POLL: Duration = Duration::from_millis(10);
/// One wait for the tail of a finished stream, or for a rendered picture's image.
const DRAIN_POLL: Duration = Duration::from_millis(50);
/// How long a picture released for rendering may take to reach the reader, counted
/// in waits of `DRAIN_POLL` so that time the app spends frozen is not held against it.
const IMAGE_LIMIT: Duration = Duration::from_secs(1);
/// Pictures the decoder's reader holds at once: the slots of `HardwareFrame`.
const OUTPUT_SLOTS: usize = 8;

// `AMEDIACODEC_BUFFER_FLAG_*`, which `ndk` does not export.
const FLAG_KEYFRAME: u32 = 1;
const FLAG_CODEC_CONFIG: u32 = 2;
const FLAG_END_OF_STREAM: u32 = 4;

// `android.media.MediaFormat` keys, which `ndk` does not export.
const KEY_MIME: &str = "mime";
const KEY_WIDTH: &str = "width";
const KEY_HEIGHT: &str = "height";
const KEY_STRIDE: &str = "stride";
const KEY_SLICE_HEIGHT: &str = "slice-height";
const KEY_MAX_INPUT_SIZE: &str = "max-input-size";
const KEY_BIT_RATE: &str = "bitrate";
const KEY_BITRATE_MODE: &str = "bitrate-mode";
const KEY_FRAME_RATE: &str = "frame-rate";
const KEY_I_FRAME_INTERVAL: &str = "i-frame-interval";
const KEY_COLOR_FORMAT: &str = "color-format";
const KEY_COLOR_STANDARD: &str = "color-standard";
const KEY_COLOR_TRANSFER: &str = "color-transfer";
const KEY_COLOR_RANGE: &str = "color-range";
const KEY_LATENCY: &str = "latency";
const KEY_LOW_LATENCY: &str = "low-latency";
const KEY_MAX_B_FRAMES: &str = "max-bframes";
const KEY_PRIORITY: &str = "priority";
const KEY_REQUEST_SYNC_FRAME: &str = "request-sync";
const KEY_VIDEO_BITRATE: &str = "video-bitrate";
const KEY_ALLOW_FRAME_DROP: &str = "allow-frame-drop";

/// `COLOR_FormatYUV420SemiPlanar`.
const COLOR_FORMAT_NV12: i32 = 21;
const BITRATE_MODE_CBR: i32 = 2;
const PRIORITY_REALTIME: i32 = 0;

/// A codec that can move between threads.
struct Codec(MediaCodec);

// SAFETY: an `AMediaCodec` is not tied to the thread that created it: each call
// posts to the codec's own looper. `Codec` is its only owner, sets no callback, and
// is not `Sync`, so calls never overlap.
unsafe impl Send for Codec {}

impl Codec {
	/// The next free input buffer, if there is one within `INPUT_POLL`.
	fn input(&self) -> Result<Option<InputBuffer<'_>>, Error> {
		match self
			.0
			.dequeue_input_buffer(INPUT_POLL)
			.map_err(failed("dequeue an input buffer"))?
		{
			DequeuedInputBufferResult::Buffer(buffer) => Ok(Some(buffer)),
			DequeuedInputBufferResult::TryAgainLater => Ok(None),
		}
	}

	fn queue(&self, buffer: InputBuffer<'_>, size: usize, time: u64, flags: u32) -> Result<(), Error> {
		self.0
			.queue_input_buffer(buffer, 0, size, time, flags)
			.map_err(failed("queue an input buffer"))
	}

	/// Queues what `fill` wrote, or gives the slot back empty if it failed.
	fn submit(
		&self,
		mut buffer: InputBuffer<'_>,
		time: u64,
		fill: impl FnOnce(&mut InputBuffer<'_>) -> Result<usize, Error>,
	) -> Result<(), Error> {
		match fill(&mut buffer) {
			Ok(size) => self.queue(buffer, size, time, 0),
			Err(error) => {
				self.queue(buffer, 0, time, 0)?;
				Err(error)
			}
		}
	}

	fn output(&self, timeout: Duration) -> Result<DequeuedOutputBufferInfoResult<'_>, Error> {
		self.0
			.dequeue_output_buffer(timeout)
			.map_err(failed("dequeue an output buffer"))
	}

	fn release(&self, buffer: OutputBuffer<'_>, render: bool) -> Result<(), Error> {
		self.0
			.release_output_buffer(buffer, render)
			.map_err(failed("release an output buffer"))
	}

	fn set(&self, key: &str, value: i32) -> Result<(), Error> {
		let mut params = MediaFormat::new();
		params.set_i32(key, value);
		self.0.set_parameters(params).map_err(failed("set a codec parameter"))
	}
}

/// Synchronous byte-buffer encoder.
pub(crate) struct Encoder {
	codec: Codec,
	config: Config,
	layout: Layout,
	state: EncoderState,
	index: u64,
	ready: VecDeque<EncodedFrame>,
	finished: bool,
}

impl Encoder {
	pub(crate) fn new(config: Config) -> Result<Self, Error> {
		picture::check_encoder(&config)?;
		let format = encoder_format(&config)?;
		let mime = config.codec.mime();
		let codec = MediaCodec::from_encoder_type(mime)
			.ok_or_else(|| Error::Codec(format!("no MediaCodec encoder for {mime}")))?;
		codec
			.configure(&format, None, MediaCodecDirection::Encoder)
			.map_err(failed("configure the encoder"))?;
		codec.start().map_err(failed("start the encoder"))?;
		// Many encoders pad: a Pixel 8a takes 1920x1080 in 1088 rows.
		let input = codec.input_format();
		let layout = Layout::new(
			input.i32(KEY_STRIDE),
			input.i32(KEY_SLICE_HEIGHT),
			config.width.get() as usize,
			config.height.get() as usize,
		)?;
		Ok(Self {
			codec: Codec(codec),
			config,
			layout,
			state: EncoderState::new(config.codec),
			index: 0,
			ready: VecDeque::new(),
			finished: false,
		})
	}

	fn check_open(&self) -> Result<(), Error> {
		if self.finished {
			return Err(Error::Codec("the encoder's stream has finished".into()));
		}
		Ok(())
	}

	pub(crate) fn encode(&mut self, timestamp: Timestamp, frame: I420<'_>, cut: bool) -> Result<(), Error> {
		self.check_open()?;
		let (width, height) = (self.config.width.get() as usize, self.config.height.get() as usize);
		frame.validate(width, height)?;
		let time = picture::sample_time(self.index, self.config.framerate)?;

		self.drain(Duration::ZERO)?;
		let mut stall = Stall::new(STUCK);
		while !stall.stuck() {
			if let Some(buffer) = self.codec.input()? {
				// Asked for only now, since a drain above may have satisfied it.
				let request = self.state.keyframe.request(cut, time);
				self.codec.submit(buffer, time as u64, |buffer| {
					let size = picture::fill_nv12(buffer.buffer_mut(), frame, width, height, self.layout)?;
					if request.is_some() {
						self.codec.set(KEY_REQUEST_SYNC_FRAME, 0)?;
					}
					Ok(size)
				})?;
				if let Some(request) = request {
					self.state.keyframe = request;
				}
				self.state.push_timestamp(time, timestamp);
				self.index += 1;
				self.drain(Duration::ZERO)?;
				return Ok(());
			}
			let found = self.drain(Duration::ZERO)?;
			stall.waited(INPUT_POLL, found);
		}
		Err(Error::Stuck(STUCK))
	}

	/// Collects every access unit the codec has ready, waiting `timeout` for each.
	fn drain(&mut self, timeout: Duration) -> Result<Drained, Error> {
		let mut found = Drained::Nothing;
		loop {
			let buffer = match self.codec.output(timeout)? {
				DequeuedOutputBufferInfoResult::Buffer(buffer) => buffer,
				DequeuedOutputBufferInfoResult::TryAgainLater => return Ok(found),
				DequeuedOutputBufferInfoResult::OutputFormatChanged
				| DequeuedOutputBufferInfoResult::OutputBuffersChanged => {
					found = Drained::Output;
					continue;
				}
			};
			found = Drained::Output;
			let info = *buffer.info();
			// An empty buffer is a marker, and `ndk` panics if it has no bytes behind it.
			let unit = if info.size() > 0 {
				access_unit(buffer.buffer(), info.offset(), info.size())
			} else {
				Ok(Bytes::new())
			};
			self.codec.release(buffer, false)?;
			let unit = unit?;
			if info.flags() & FLAG_CODEC_CONFIG != 0 {
				self.state.set_parameter_sets(unit);
			} else if !unit.is_empty() {
				let keyframe = info.flags() & FLAG_KEYFRAME != 0;
				self.ready
					.push_back(self.state.output(info.presentation_time_us(), keyframe, unit));
			}
			if info.flags() & FLAG_END_OF_STREAM != 0 {
				return Ok(Drained::Ended);
			}
		}
	}

	pub(crate) fn receive(&mut self) -> Result<Option<EncodedFrame>, Error> {
		if self.ready.is_empty() && !self.finished {
			self.drain(Duration::ZERO)?;
		}
		Ok(self.ready.pop_front())
	}

	pub(crate) fn finish(&mut self) -> Result<(), Error> {
		self.check_open()?;
		let time = picture::sample_time(self.index, self.config.framerate)?;
		let mut stall = Stall::new(STUCK);
		while !stall.stuck() {
			if !self.finished {
				if let Some(buffer) = self.codec.input()? {
					self.codec.queue(buffer, 0, time as u64, FLAG_END_OF_STREAM)?;
					self.finished = true;
					stall = Stall::new(STUCK);
				} else {
					let found = self.drain(Duration::ZERO)?;
					stall.waited(INPUT_POLL, found);
				}
				continue;
			}
			let found = self.drain(DRAIN_POLL)?;
			if found == Drained::Ended {
				return Ok(());
			}
			stall.waited(DRAIN_POLL, found);
		}
		Err(Error::Stuck(STUCK))
	}

	pub(crate) fn set_bitrate(&mut self, bitrate: NonZeroU32) -> Result<(), Error> {
		self.check_open()?;
		self.codec.set(KEY_VIDEO_BITRATE, picture::bitrate(bitrate)?)
	}
}

fn encoder_format(config: &Config) -> Result<MediaFormat, Error> {
	let (width, height) = picture::dimensions(config)?;
	let mut format = MediaFormat::new();
	format.set_str(KEY_MIME, config.codec.mime());
	format.set_i32(KEY_WIDTH, width);
	format.set_i32(KEY_HEIGHT, height);
	format.set_i32(KEY_COLOR_FORMAT, COLOR_FORMAT_NV12);
	format.set_i32(KEY_BIT_RATE, picture::bitrate(config.bitrate)?);
	format.set_i32(KEY_BITRATE_MODE, BITRATE_MODE_CBR);
	// A rate-control hint, and an integer key: at least 1 for a slower stream.
	format.set_i32(KEY_FRAME_RATE, config.framerate.as_f64().round().max(1.0) as i32);
	// Android refuses a video encoder without it. A float keeps a sub-second one.
	format.set_f32(KEY_I_FRAME_INTERVAL, config.keyframe_interval.as_secs_f32());
	// Hints toward one picture in, one out, which a device may ignore.
	format.set_i32(KEY_LATENCY, 1);
	format.set_i32(KEY_LOW_LATENCY, 1);
	format.set_i32(KEY_MAX_B_FRAMES, 0);
	format.set_i32(KEY_PRIORITY, PRIORITY_REALTIME);
	format.set_i32(KEY_COLOR_STANDARD, picture::color_standard(config.color)?);
	format.set_i32(
		KEY_COLOR_TRANSFER,
		match config.color.transfer {
			Transfer::Bt709 => 3,
			Transfer::Pq => 6,
			Transfer::Hlg => 7,
		},
	);
	format.set_i32(
		KEY_COLOR_RANGE,
		match config.color.range {
			Range::Full => 1,
			Range::Limited => 2,
		},
	);
	Ok(format)
}

/// The access unit a `BufferInfo` delimits within its buffer.
fn access_unit(buffer: &[u8], offset: i32, size: i32) -> Result<Bytes, Error> {
	usize::try_from(offset)
		.ok()
		.zip(usize::try_from(size).ok())
		.and_then(|(offset, size)| buffer.get(offset..offset.checked_add(size)?))
		.map(Bytes::copy_from_slice)
		.ok_or_else(|| {
			Error::Codec(format!(
				"MediaCodec placed {size} bytes at {offset} in a {} byte buffer",
				buffer.len()
			))
		})
}

/// The reader every decoded picture is a slot of.
struct Reader(ImageReader);

// SAFETY: the NDK serializes the `AImageReader` calls (acquire, delete) on the
// reader's own lock (AOSP `media/ndk/NdkImageReader.cpp`), so any thread may make
// them and the last owner may drop it. The listeners `ndk` stores beside the handle
// are `Send`, unreachable through `&ImageReader`, and run only on the reader's own
// callback thread.
unsafe impl Send for Reader {}
unsafe impl Sync for Reader {}

/// An acquired image, keeping its slot from being written until it is dropped.
pub(crate) struct RetainedImage {
	/// Declared first to be dropped first: deleting the reader invalidates it, and
	/// `Decoder::held` counts readers, so its slot has to be free by then.
	image: Image,
	_reader: Arc<Reader>,
	/// The image's own buffer, valid as long as `image`.
	buffer: NonNull<c_void>,
}

// SAFETY: an `AImage` is an owned handle to one slot, not tied to a thread.
// `buffer` is only handed out, and `_reader` is itself `Send + Sync`. Not `Sync`:
// reading a plane may lock the buffer on first use, which the NDK does not document
// as safe from two threads at once.
unsafe impl Send for RetainedImage {}

impl RetainedImage {
	pub(crate) fn as_ptr(&self) -> NonNull<c_void> {
		self.buffer
	}

	pub(crate) fn read_i420(frame: &HardwareFrame) -> Result<DecodedFrame, Error> {
		let image = &frame.image;
		let window = Window {
			left: frame.left,
			top: frame.top,
			width: frame.width.get(),
			height: frame.height.get(),
		};
		// `YUV_420_888` always has Y, U, and V in this order; only strides vary.
		let planes = [image.plane(0)?, image.plane(1)?, image.plane(2)?];
		Ok(DecodedFrame {
			timestamp: frame.timestamp,
			width: frame.width,
			height: frame.height,
			data: picture::read_i420(planes, window)?.into(),
		})
	}

	fn plane(&self, index: i32) -> Result<Plane<'_>, Error> {
		let stride = |value: i32| {
			usize::try_from(value).map_err(|_| Error::Codec(format!("image plane {index} has the stride {value}")))
		};
		Ok(Plane {
			data: self.image.plane_data(index).map_err(failed("read an image plane"))?,
			row: stride(
				self.image
					.plane_row_stride(index)
					.map_err(failed("read an image row stride"))?,
			)?,
			pixel: stride(
				self.image
					.plane_pixel_stride(index)
					.map_err(failed("read an image pixel stride"))?,
			)?,
		})
	}
}

/// Counts images as they reach the reader, which happens on another thread some
/// time after the codec's output buffer is released.
#[derive(Default)]
struct Arrivals {
	count: Mutex<u64>,
	changed: Condvar,
}

impl Arrivals {
	fn notify(&self) {
		let mut count = self.count.lock().unwrap_or_else(PoisonError::into_inner);
		*count = count.wrapping_add(1);
		self.changed.notify_all();
	}

	fn count(&self) -> u64 {
		*self.count.lock().unwrap_or_else(PoisonError::into_inner)
	}

	/// Waits for an image after the first `seen`, returning whether one came.
	fn wait(&self, seen: u64, timeout: Duration) -> bool {
		let count = self.count.lock().unwrap_or_else(PoisonError::into_inner);
		let (count, _) = self
			.changed
			.wait_timeout_while(count, timeout, |count| *count == seen)
			.unwrap_or_else(PoisonError::into_inner);
		*count != seen
	}
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
	/// Taking access units.
	Open,
	/// End of input is queued and the codec still has output.
	Finishing,
	/// The codec reported the end of its output.
	Ended,
}

/// Decoder rendering into an `ImageReader`, whose images are `AHardwareBuffer`s.
pub(crate) struct Decoder {
	/// Declared first to be dropped first, since it writes into the reader.
	codec: Codec,
	reader: Arc<Reader>,
	arrivals: Arc<Arrivals>,
	/// Acquired pictures, at most one per slot.
	ready: VecDeque<HardwareFrame>,
	phase: Phase,
}

impl Decoder {
	pub(crate) fn new(config: Config) -> Result<Self, Error> {
		let (width, height) = picture::dimensions(&config)?;
		let mut reader = ImageReader::new_with_usage(
			width,
			height,
			ImageFormat::YUV_420_888,
			HardwareBufferUsage::GPU_SAMPLED_IMAGE | HardwareBufferUsage::CPU_READ_OFTEN,
			OUTPUT_SLOTS as i32,
		)
		.map_err(failed("create the ImageReader"))?;
		let arrivals = Arc::new(Arrivals::default());
		let notify = arrivals.clone();
		reader
			.set_image_listener(Box::new(move |_| notify.notify()))
			.map_err(failed("register the image listener"))?;
		// Android requires one if a caller may acquire a buffer beyond its image. The
		// caller's own reference keeps the memory, so there is nothing to do in it.
		reader
			.set_buffer_removed_listener(Box::new(|_, _| {}))
			.map_err(failed("register the buffer removal listener"))?;
		let window = reader.window().map_err(failed("get the ImageReader window"))?;

		let mime = config.codec.mime();
		let codec = MediaCodec::from_decoder_type(mime)
			.ok_or_else(|| Error::Codec(format!("no MediaCodec decoder for {mime}")))?;
		let mut format = MediaFormat::new();
		format.set_str(KEY_MIME, mime);
		format.set_i32(KEY_WIDTH, width);
		format.set_i32(KEY_HEIGHT, height);
		format.set_i32(KEY_MAX_INPUT_SIZE, picture::max_access_unit(&config)?);
		// The reader is not a display: hold pictures back rather than drop them.
		format.set_i32(KEY_ALLOW_FRAME_DROP, 0);
		format.set_i32(KEY_LOW_LATENCY, 1);
		format.set_i32(KEY_PRIORITY, PRIORITY_REALTIME);
		codec
			.configure(&format, Some(&window), MediaCodecDirection::Decoder)
			.map_err(failed("configure the decoder"))?;
		codec.start().map_err(failed("start the decoder"))?;
		Ok(Self {
			codec: Codec(codec),
			reader: Arc::new(Reader(reader)),
			arrivals,
			ready: VecDeque::new(),
			phase: Phase::Open,
		})
	}

	pub(crate) fn decode(&mut self, timestamp: Timestamp, access_unit: &[u8]) -> Result<(), Error> {
		if access_unit.is_empty() {
			return Err(Error::InvalidConfig("the access unit is empty".into()));
		}
		// An image carries its time as nanoseconds in an `i64`.
		let time = timestamp.as_micros();
		if time > i64::MAX as u64 / 1_000 {
			return Err(Error::InvalidConfig("the timestamp exceeds Android's range".into()));
		}
		self.submit(|codec, buffer| {
			codec.submit(buffer, time, |buffer| {
				let target = buffer.buffer_mut();
				let capacity = target.len();
				let target = target.get_mut(..access_unit.len()).ok_or_else(|| {
					Error::Codec(format!(
						"MediaCodec input buffer is {capacity} bytes, needs {}",
						access_unit.len()
					))
				})?;
				picture::copy(target, access_unit);
				Ok(access_unit.len())
			})
		})?;
		self.drain(Duration::ZERO)?;
		Ok(())
	}

	/// Passes a free input buffer to `queue`, collecting output until there is one.
	fn submit(&mut self, queue: impl FnOnce(&Codec, InputBuffer<'_>) -> Result<(), Error>) -> Result<(), Error> {
		if self.phase != Phase::Open {
			return Err(Error::Codec("the decoder's stream has finished".into()));
		}
		self.drain(Duration::ZERO)?;
		let mut stall = Stall::new(STUCK);
		while !stall.stuck() {
			if let Some(buffer) = self.codec.input()? {
				return queue(&self.codec, buffer);
			}
			let found = self.drain(Duration::ZERO)?;
			// Only the caller can make room, so waiting any longer is pointless.
			if self.held() == OUTPUT_SLOTS {
				return Err(Error::Full);
			}
			stall.waited(INPUT_POLL, found);
		}
		Err(Error::Stuck(STUCK))
	}

	/// Reader slots taken by images, whether in `ready` or in the caller's frames.
	fn held(&self) -> usize {
		Arc::strong_count(&self.reader) - 1
	}

	/// Renders the pictures the codec has ready, waiting `timeout` for each, and
	/// acquires their images.
	///
	/// Android silently discards a picture rendered while the reader has no slot for
	/// it, even with `KEY_ALLOW_FRAME_DROP` off, and before API level 31 may replace
	/// one not acquired yet. So each is acquired before the next is rendered, and
	/// those without a slot stay in the codec.
	fn drain(&mut self, timeout: Duration) -> Result<Drained, Error> {
		let mut found = Drained::Nothing;
		while self.held() < OUTPUT_SLOTS {
			match self.codec.output(timeout)? {
				DequeuedOutputBufferInfoResult::Buffer(buffer) => {
					// `OutputBuffer::buffer` panics here: a surface codec has no bytes.
					let info = *buffer.info();
					let render = info.size() > 0 && info.flags() & FLAG_CODEC_CONFIG == 0;
					// Read before rendering, so the image cannot arrive unnoticed.
					let seen = self.arrivals.count();
					self.codec.release(buffer, render)?;
					if info.flags() & FLAG_END_OF_STREAM != 0 {
						self.phase = Phase::Ended;
					}
					if render {
						self.acquire(seen)?;
					}
					if self.phase == Phase::Ended {
						return Ok(Drained::Ended);
					}
				}
				DequeuedOutputBufferInfoResult::TryAgainLater => break,
				DequeuedOutputBufferInfoResult::OutputFormatChanged
				| DequeuedOutputBufferInfoResult::OutputBuffersChanged => {}
			}
			found = Drained::Output;
		}
		Ok(found)
	}

	/// Acquires the image of the picture just rendered, given the arrivals before it.
	fn acquire(&mut self, mut seen: u64) -> Result<(), Error> {
		let mut stall = Stall::new(IMAGE_LIMIT);
		loop {
			match self.reader.0.acquire_next_image().map_err(failed("acquire an image"))? {
				AcquireResult::Image(image) => {
					let frame = self.retain(image)?;
					self.ready.push_back(frame);
					return Ok(());
				}
				AcquireResult::NoBufferAvailable => {
					// Checked only after looking again, since the image may have come as
					// the last wait ran out.
					if stall.stuck() {
						return Err(Error::Codec("a decoded picture never reached the ImageReader".into()));
					}
					let found = if self.arrivals.wait(seen, DRAIN_POLL) {
						Drained::Output
					} else {
						Drained::Nothing
					};
					stall.waited(DRAIN_POLL, found);
					seen = self.arrivals.count();
				}
				AcquireResult::MaxImagesAcquired => {
					return Err(Error::Codec(
						"the ImageReader has no slot for a rendered picture".into(),
					));
				}
			}
		}
	}

	fn retain(&self, image: Image) -> Result<HardwareFrame, Error> {
		let width = image.width().map_err(failed("read an image width"))?;
		let height = image.height().map_err(failed("read an image height"))?;
		let crop = image.crop_rect().map_err(failed("read an image crop"))?;
		let window = picture::visible(width, height, (crop.left, crop.top, crop.right, crop.bottom))?;
		// The image carries the access unit's time, so a lost picture shifts no other.
		let nanos = image.timestamp().map_err(failed("read an image timestamp"))?;
		let nanos =
			u64::try_from(nanos).map_err(|_| Error::Codec(format!("MediaCodec produced an image at {nanos} ns")))?;
		let buffer = image
			.hardware_buffer()
			.map_err(failed("get an image's AHardwareBuffer"))?
			.as_ptr();
		let (Some(buffer), Some(width), Some(height)) = (
			NonNull::new(buffer.cast()),
			NonZeroU32::new(window.width),
			NonZeroU32::new(window.height),
		) else {
			return Err(Error::Codec("MediaCodec produced an image without a picture".into()));
		};
		Ok(HardwareFrame {
			timestamp: Timestamp::from_micros(nanos / 1_000),
			left: window.left,
			top: window.top,
			width,
			height,
			image: RetainedImage {
				image,
				_reader: self.reader.clone(),
				buffer,
			},
		})
	}

	pub(crate) fn receive(&mut self) -> Result<Option<HardwareFrame>, Error> {
		let mut stall = Stall::new(STUCK);
		while !stall.stuck() {
			if let Some(frame) = self.ready.pop_front() {
				return Ok(Some(frame));
			}
			let found = match self.phase {
				Phase::Ended => return Ok(None),
				Phase::Open => self.drain(Duration::ZERO)?,
				Phase::Finishing => self.drain(DRAIN_POLL)?,
			};
			if self.ready.is_empty() {
				if self.phase == Phase::Open {
					return Ok(None);
				}
				if self.phase == Phase::Finishing && self.held() == OUTPUT_SLOTS {
					return Err(Error::Full);
				}
			}
			stall.waited(DRAIN_POLL, found);
		}
		Err(Error::Stuck(STUCK))
	}

	pub(crate) fn finish(&mut self) -> Result<(), Error> {
		self.submit(|codec, buffer| codec.queue(buffer, 0, 0, FLAG_END_OF_STREAM))?;
		self.phase = Phase::Finishing;
		Ok(())
	}
}

fn failed(what: &'static str) -> impl FnOnce(MediaError) -> Error {
	move |error| Error::Codec(format!("failed to {what}: {error}"))
}

#[cfg(test)]
mod test;
