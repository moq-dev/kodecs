//! Private Android NDK shell.
//!
//! [`ffi`] owns the native handles and makes the calls. This module decides which
//! to make: every buffer slot taken from a codec goes back to it before an error is
//! returned, or is kept until its picture has a slot in the reader.

use std::collections::VecDeque;
use std::ffi::{CStr, c_void};
use std::num::NonZeroU32;
use std::ptr::NonNull;
use std::sync::Arc;
use std::time::Duration;

use crate::decode::HardwareFrame;
use crate::encode::I420;
use crate::picture::{self, Layout, Window};
use crate::state::{Drained, EncoderState, STUCK, Stall};
use crate::{Config, DecodedFrame, EncodedFrame, Error, Range, Timestamp, Transfer};

mod ffi;

use ffi::{Acquired, Codec, Dequeued, Format, Image, Input, Output, Reader};

/// One wait for an input buffer, between collections of the output that frees one.
const INPUT_POLL: Duration = Duration::from_millis(10);
/// One wait for the tail of a finished stream, or for a rendered picture's image.
const DRAIN_POLL: Duration = Duration::from_millis(50);
/// How long a picture released for rendering may take to reach the reader, counted
/// in waits of `DRAIN_POLL` so that time the app spends frozen is not held against it.
const IMAGE_LIMIT: Duration = Duration::from_secs(1);
/// Pictures the decoder's reader holds at once: the slots of `HardwareFrame`.
const OUTPUT_SLOTS: usize = 8;

// `android.media.MediaFormat` keys.
const KEY_MIME: &CStr = c"mime";
const KEY_WIDTH: &CStr = c"width";
const KEY_HEIGHT: &CStr = c"height";
const KEY_STRIDE: &CStr = c"stride";
const KEY_SLICE_HEIGHT: &CStr = c"slice-height";
const KEY_MAX_INPUT_SIZE: &CStr = c"max-input-size";
const KEY_BIT_RATE: &CStr = c"bitrate";
const KEY_BITRATE_MODE: &CStr = c"bitrate-mode";
const KEY_FRAME_RATE: &CStr = c"frame-rate";
const KEY_I_FRAME_INTERVAL: &CStr = c"i-frame-interval";
const KEY_COLOR_FORMAT: &CStr = c"color-format";
const KEY_COLOR_STANDARD: &CStr = c"color-standard";
const KEY_COLOR_TRANSFER: &CStr = c"color-transfer";
const KEY_COLOR_RANGE: &CStr = c"color-range";
const KEY_LATENCY: &CStr = c"latency";
const KEY_LOW_LATENCY: &CStr = c"low-latency";
const KEY_MAX_B_FRAMES: &CStr = c"max-bframes";
const KEY_PRIORITY: &CStr = c"priority";
const KEY_REQUEST_SYNC_FRAME: &CStr = c"request-sync";
const KEY_VIDEO_BITRATE: &CStr = c"video-bitrate";
const KEY_ALLOW_FRAME_DROP: &CStr = c"allow-frame-drop";

/// `COLOR_FormatYUV420SemiPlanar`.
const COLOR_FORMAT_NV12: i32 = 21;
const BITRATE_MODE_CBR: i32 = 2;
const PRIORITY_REALTIME: i32 = 0;

const fn mime(codec: crate::Codec) -> &'static CStr {
	match codec {
		crate::Codec::H264 => c"video/avc",
		crate::Codec::H265 => c"video/hevc",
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
		let codec = Codec::encoder(mime(config.codec), &encoder_format(&config)?)?;
		// Many encoders pad: a Pixel 8a takes 1920x1080 in 1088 rows.
		let input = codec.input_format()?;
		let layout = Layout::new(
			input.i32(KEY_STRIDE),
			input.i32(KEY_SLICE_HEIGHT),
			config.width.get() as usize,
			config.height.get() as usize,
		)?;
		Ok(Self {
			codec,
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
			if let Some(buffer) = self.codec.dequeue_input(INPUT_POLL)? {
				// Asked for only now, since a drain above may have satisfied it.
				let request = self.state.keyframe.request(cut, time);
				self.codec.submit(buffer, time as u64, |buffer| {
					let size = picture::fill_nv12(buffer, frame, width, height, self.layout)?;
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
			let output = match self.codec.dequeue_output(timeout)? {
				Dequeued::Buffer(output) => output,
				Dequeued::Nothing => return Ok(found),
				Dequeued::Changed => {
					found = Drained::Output;
					continue;
				}
			};
			found = Drained::Output;
			let (time, keyframe, config, end) = (output.time(), output.keyframe(), output.config(), output.end());
			let unit = self.codec.read(&output);
			self.codec.release(output, false)?;
			let unit = unit?;
			if config {
				self.state.add_parameter_sets(&unit)?;
			} else if !unit.is_empty() {
				self.ready.push_back(self.state.output(time, keyframe, unit)?);
			}
			if end {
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
				if let Some(buffer) = self.codec.dequeue_input(INPUT_POLL)? {
					self.codec.end(buffer, time as u64)?;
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

fn encoder_format(config: &Config) -> Result<Format, Error> {
	let (width, height) = picture::dimensions(config)?;
	let mut format = Format::new()?;
	format.set_str(KEY_MIME, mime(config.codec));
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

/// An acquired image and its `AHardwareBuffer`.
pub(crate) struct RetainedImage {
	image: Image,
	/// The image's own buffer, valid as long as `image`.
	buffer: NonNull<c_void>,
}

// SAFETY: `Image` is `Send`, and `buffer` is only handed out.
unsafe impl Send for RetainedImage {}

impl RetainedImage {
	pub(crate) fn as_ptr(&self) -> NonNull<c_void> {
		self.buffer
	}

	pub(crate) fn read_i420(frame: &HardwareFrame) -> Result<DecodedFrame, Error> {
		let image = &frame.image.image;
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
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
	/// Taking access units.
	Open,
	/// End of input is queued and the codec still has output.
	Finishing,
	/// The codec reported the end of its output.
	Ended,
	/// The codec reported the end of its output with a picture that was then lost.
	Failed,
}

/// Decoder rendering into an `ImageReader`, whose images are `AHardwareBuffer`s.
pub(crate) struct Decoder {
	/// Declared first to be dropped first, since it writes into the reader.
	codec: Codec,
	reader: Arc<Reader>,
	/// A picture taken from the codec while no slot was free, rendered before any other.
	waiting: Option<Output>,
	/// Acquired pictures, at most one per slot.
	ready: VecDeque<HardwareFrame>,
	phase: Phase,
}

impl Decoder {
	pub(crate) fn new(config: Config) -> Result<Self, Error> {
		let (width, height) = picture::dimensions(&config)?;
		let reader = Reader::new(width, height, OUTPUT_SLOTS as i32)?;
		let mut format = Format::new()?;
		format.set_str(KEY_MIME, mime(config.codec));
		format.set_i32(KEY_WIDTH, width);
		format.set_i32(KEY_HEIGHT, height);
		format.set_i32(KEY_MAX_INPUT_SIZE, picture::max_access_unit(&config)?);
		// The reader is not a display: hold pictures back rather than drop them.
		format.set_i32(KEY_ALLOW_FRAME_DROP, 0);
		format.set_i32(KEY_LOW_LATENCY, 1);
		format.set_i32(KEY_PRIORITY, PRIORITY_REALTIME);
		let codec = Codec::decoder(mime(config.codec), &format, &reader)?;
		Ok(Self {
			codec,
			reader,
			waiting: None,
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
			codec.submit(buffer, time, |target| {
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
	fn submit(&mut self, queue: impl FnOnce(&Codec, Input) -> Result<(), Error>) -> Result<(), Error> {
		if self.phase != Phase::Open {
			return Err(Error::Codec("the decoder's stream has finished".into()));
		}
		self.drain(Duration::ZERO)?;
		let mut stall = Stall::new(STUCK);
		while !stall.stuck() {
			if let Some(buffer) = self.codec.dequeue_input(INPUT_POLL)? {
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
	/// one not acquired yet. So each is acquired before the next is rendered, and the
	/// first without a slot waits, with the rest behind it in the codec. Whatever needs
	/// no slot, such as the end of the stream, is taken regardless.
	fn drain(&mut self, timeout: Duration) -> Result<Drained, Error> {
		let mut found = Drained::Nothing;
		loop {
			let output = match self.waiting.take() {
				Some(output) => output,
				None => match self.codec.dequeue_output(timeout)? {
					Dequeued::Buffer(output) => output,
					Dequeued::Nothing => return Ok(found),
					Dequeued::Changed => {
						found = Drained::Output;
						continue;
					}
				},
			};
			let render = !output.is_empty() && !output.config();
			if render && self.held() == OUTPUT_SLOTS {
				self.waiting = Some(output);
				return Ok(found);
			}
			let end = output.end();
			// Read before rendering, so the image cannot arrive unnoticed.
			let seen = self.reader.arrived();
			self.codec.release(output, render)?;
			let acquired = if render { self.acquire(seen) } else { Ok(()) };
			if end {
				// Losing the last picture is not a clean end, but nothing follows it either.
				self.phase = if acquired.is_ok() { Phase::Ended } else { Phase::Failed };
			}
			acquired?;
			if end {
				return Ok(Drained::Ended);
			}
			found = Drained::Output;
		}
	}

	/// Acquires the image of the picture just rendered, given the arrivals before it.
	fn acquire(&mut self, mut seen: u64) -> Result<(), Error> {
		let mut stall = Stall::new(IMAGE_LIMIT);
		loop {
			match self.reader.acquire()? {
				Acquired::Image(image) => {
					let frame = retain(image)?;
					self.ready.push_back(frame);
					return Ok(());
				}
				Acquired::Nothing => {
					// Checked only after looking again, since the image may have come as
					// the last wait ran out.
					if stall.stuck() {
						return Err(Error::Codec("a decoded picture never reached the ImageReader".into()));
					}
					let found = if self.reader.wait(seen, DRAIN_POLL) {
						Drained::Output
					} else {
						Drained::Nothing
					};
					stall.waited(DRAIN_POLL, found);
					seen = self.reader.arrived();
				}
				Acquired::Full => {
					return Err(Error::Codec(
						"the ImageReader has no slot for a rendered picture".into(),
					));
				}
			}
		}
	}

	pub(crate) fn receive(&mut self) -> Result<Option<HardwareFrame>, Error> {
		let mut stall = Stall::new(STUCK);
		while !stall.stuck() {
			if let Some(frame) = self.ready.pop_front() {
				return Ok(Some(frame));
			}
			let found = match self.phase {
				Phase::Ended => return Ok(None),
				Phase::Failed => return Err(Error::Codec("the last picture of the stream was lost".into())),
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
		self.submit(|codec, buffer| codec.end(buffer, 0))?;
		self.phase = Phase::Finishing;
		Ok(())
	}
}

fn retain(image: Image) -> Result<HardwareFrame, Error> {
	let window = picture::visible(image.width()?, image.height()?, image.crop()?)?;
	// The image carries the access unit's time, so a lost picture shifts no other.
	let nanos = image.time()?;
	let nanos =
		u64::try_from(nanos).map_err(|_| Error::Codec(format!("MediaCodec produced an image at {nanos} ns")))?;
	let (Some(width), Some(height)) = (NonZeroU32::new(window.width), NonZeroU32::new(window.height)) else {
		return Err(Error::Codec("MediaCodec produced an image without a picture".into()));
	};
	let buffer = image.buffer()?;
	Ok(HardwareFrame {
		timestamp: Timestamp::from_micros(nanos / 1_000),
		left: window.left,
		top: window.top,
		width,
		height,
		image: RetainedImage { image, buffer },
	})
}

#[cfg(test)]
mod test;
