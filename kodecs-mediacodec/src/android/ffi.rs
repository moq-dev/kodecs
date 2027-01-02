//! Owners of the native handles, one method per NDK call.
//!
//! `ndk` 0.9 has these too, but it moves the `Box` a listener's context points into
//! after taking that pointer, which invalidates it wherever the reader itself is
//! placed, and it panics where a lost codec has no buffer to give. Here a context
//! points into an `Arc`, and a missing buffer is an error.

use std::ffi::{CStr, c_void};
use std::mem::MaybeUninit;
use std::ptr::{self, NonNull};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use ndk_sys as sys;

use crate::Error;
use crate::picture::Plane;

fn check(status: sys::media_status_t, what: &str) -> Result<(), Error> {
	match status {
		sys::media_status_t::AMEDIA_OK => Ok(()),
		sys::media_status_t(status) => Err(Error::Codec(format!("failed to {what}: media status {status}"))),
	}
}

fn owned<T>(handle: *mut T, what: &str) -> Result<NonNull<T>, Error> {
	NonNull::new(handle).ok_or_else(|| Error::Codec(format!("failed to {what}")))
}

/// The NDK reports a size_t, but even a byte slice cannot span more than isize::MAX bytes.
fn check_buffer_len(len: usize) -> Result<(), Error> {
	if len > isize::MAX as usize {
		return Err(Error::Codec(format!("MediaCodec buffer of {len} bytes is too large")));
	}
	Ok(())
}

/// Reads one value through an out-pointer, which `read` writes if it succeeds.
fn get<T: Default>(what: &str, read: impl FnOnce(&mut T) -> sys::media_status_t) -> Result<T, Error> {
	let mut value = T::default();
	check(read(&mut value), what)?;
	Ok(value)
}

fn micros(timeout: Duration) -> i64 {
	timeout.as_micros().try_into().unwrap_or(i64::MAX)
}

/// An owned `AMediaFormat`.
pub(super) struct Format(NonNull<sys::AMediaFormat>);

impl Format {
	pub(super) fn new() -> Result<Self, Error> {
		// SAFETY: it takes nothing and gives an owned handle.
		owned(unsafe { sys::AMediaFormat_new() }, "create a MediaFormat").map(Self)
	}

	pub(super) fn set_i32(&mut self, key: &CStr, value: i32) {
		// SAFETY: the handle is live, and the NDK copies the key.
		unsafe { sys::AMediaFormat_setInt32(self.0.as_ptr(), key.as_ptr(), value) }
	}

	pub(super) fn set_f32(&mut self, key: &CStr, value: f32) {
		// SAFETY: the handle is live, and the NDK copies the key.
		unsafe { sys::AMediaFormat_setFloat(self.0.as_ptr(), key.as_ptr(), value) }
	}

	pub(super) fn set_str(&mut self, key: &CStr, value: &CStr) {
		// SAFETY: the handle is live, and the NDK copies both strings.
		unsafe { sys::AMediaFormat_setString(self.0.as_ptr(), key.as_ptr(), value.as_ptr()) }
	}

	pub(super) fn i32(&self, key: &CStr) -> Option<i32> {
		let mut value = 0;
		// SAFETY: the handle is live, the key is NUL-terminated, and `value` is writable.
		unsafe { sys::AMediaFormat_getInt32(self.0.as_ptr(), key.as_ptr(), &mut value) }.then_some(value)
	}
}

impl Drop for Format {
	fn drop(&mut self) {
		// SAFETY: this is the only owner. The status only reports a null handle.
		unsafe { sys::AMediaFormat_delete(self.0.as_ptr()) };
	}
}

/// An input buffer taken from a codec, until it is queued.
pub(super) struct Input(usize);

/// An output buffer taken from a codec, until it is released.
pub(super) struct Output {
	index: usize,
	info: sys::AMediaCodecBufferInfo,
}

impl Output {
	pub(super) fn is_empty(&self) -> bool {
		self.info.size <= 0
	}

	pub(super) fn time(&self) -> i64 {
		self.info.presentationTimeUs
	}

	pub(super) fn keyframe(&self) -> bool {
		self.has(sys::AMEDIACODEC_BUFFER_FLAG_KEY_FRAME)
	}

	pub(super) fn config(&self) -> bool {
		self.has(sys::AMEDIACODEC_BUFFER_FLAG_CODEC_CONFIG)
	}

	pub(super) fn end(&self) -> bool {
		self.has(sys::AMEDIACODEC_BUFFER_FLAG_END_OF_STREAM)
	}

	fn has(&self, flag: u32) -> bool {
		self.info.flags & flag != 0
	}
}

/// What a wait for output found.
pub(super) enum Dequeued {
	Buffer(Output),
	/// The format or the set of buffers changed.
	Changed,
	Nothing,
}

/// An owned `AMediaCodec`, used synchronously.
///
/// `Input` and `Output` are only given to the codec they came from.
pub(super) struct Codec(NonNull<sys::AMediaCodec>);

// SAFETY: an `AMediaCodec` is not tied to the thread that created it: each call
// posts to the codec's own looper. `Codec` is its only owner, sets no callback, and
// is not `Sync`, so calls never overlap.
unsafe impl Send for Codec {}

impl Codec {
	/// Opens and starts an encoder.
	pub(super) fn encoder(mime: &CStr, format: &Format) -> Result<Self, Error> {
		// SAFETY: `mime` is NUL-terminated, and the result is an owned handle.
		let codec = unsafe { sys::AMediaCodec_createEncoderByType(mime.as_ptr()) };
		let codec = Self(owned(codec, &format!("find a MediaCodec encoder for {mime:?}"))?);
		codec.start(format, ptr::null_mut(), sys::AMEDIACODEC_CONFIGURE_FLAG_ENCODE as u32)?;
		Ok(codec)
	}

	/// Opens and starts a decoder that renders into `reader`.
	pub(super) fn decoder(mime: &CStr, format: &Format, reader: &Reader) -> Result<Self, Error> {
		// SAFETY: `mime` is NUL-terminated, and the result is an owned handle.
		let codec = unsafe { sys::AMediaCodec_createDecoderByType(mime.as_ptr()) };
		let codec = Self(owned(codec, &format!("find a MediaCodec decoder for {mime:?}"))?);
		codec.start(format, reader.window()?, 0)?;
		Ok(codec)
	}

	fn start(&self, format: &Format, window: *mut sys::ANativeWindow, flags: u32) -> Result<(), Error> {
		let codec = self.0.as_ptr();
		// SAFETY: the handles are live, and `window` is null or live for this call. The
		// codec takes its own reference to a window.
		let status = unsafe { sys::AMediaCodec_configure(codec, format.0.as_ptr(), window, ptr::null_mut(), flags) };
		check(status, "configure the codec")?;
		// SAFETY: the handle is live.
		check(unsafe { sys::AMediaCodec_start(codec) }, "start the codec")
	}

	pub(super) fn input_format(&self) -> Result<Format, Error> {
		// SAFETY: the handle is live, and the result is an owned handle.
		owned(
			unsafe { sys::AMediaCodec_getInputFormat(self.0.as_ptr()) },
			"get the codec's input format",
		)
		.map(Format)
	}

	pub(super) fn dequeue_input(&self, timeout: Duration) -> Result<Option<Input>, Error> {
		// SAFETY: the handle is live.
		let index = unsafe { sys::AMediaCodec_dequeueInputBuffer(self.0.as_ptr(), micros(timeout)) };
		match usize::try_from(index) {
			Ok(index) => Ok(Some(Input(index))),
			Err(_) if index == sys::AMEDIACODEC_INFO_TRY_AGAIN_LATER as isize => Ok(None),
			Err(_) => Err(Error::Codec(format!(
				"failed to dequeue an input buffer: media status {index}"
			))),
		}
	}

	/// Queues what `fill` wrote, or gives the buffer back empty if it failed.
	pub(super) fn submit(
		&self,
		input: Input,
		time: u64,
		fill: impl FnOnce(&mut [MaybeUninit<u8>]) -> Result<usize, Error>,
	) -> Result<(), Error> {
		let mut len = 0;
		// SAFETY: the handle is live, and `len` is writable.
		let data = unsafe { sys::AMediaCodec_getInputBuffer(self.0.as_ptr(), input.0, &mut len) };
		let filled = owned(data, "get an input buffer").and_then(|data| {
			check_buffer_len(len)?;
			// SAFETY: the codec gave out `len` bytes that are the client's until the buffer
			// is queued, which takes `input`. They may be uninitialized.
			fill(unsafe { std::slice::from_raw_parts_mut(data.as_ptr().cast(), len) })
		});
		match filled {
			Ok(size) => self.queue(input, size, time, 0),
			Err(error) => {
				// Why the buffer was not filled matters more than whether the codec took it back.
				drop(self.queue(input, 0, time, 0));
				Err(error)
			}
		}
	}

	/// Queues the end of the input.
	pub(super) fn end(&self, input: Input, time: u64) -> Result<(), Error> {
		self.queue(input, 0, time, sys::AMEDIACODEC_BUFFER_FLAG_END_OF_STREAM)
	}

	fn queue(&self, input: Input, size: usize, time: u64, flags: u32) -> Result<(), Error> {
		// SAFETY: the handle is live, and the NDK checks the index and size.
		let status = unsafe { sys::AMediaCodec_queueInputBuffer(self.0.as_ptr(), input.0, 0, size, time, flags) };
		check(status, "queue an input buffer")
	}

	pub(super) fn dequeue_output(&self, timeout: Duration) -> Result<Dequeued, Error> {
		let mut info = sys::AMediaCodecBufferInfo {
			offset: 0,
			size: 0,
			presentationTimeUs: 0,
			flags: 0,
		};
		// SAFETY: the handle is live, and `info` is writable.
		let index = unsafe { sys::AMediaCodec_dequeueOutputBuffer(self.0.as_ptr(), &mut info, micros(timeout)) };
		if let Ok(index) = usize::try_from(index) {
			return Ok(Dequeued::Buffer(Output { index, info }));
		}
		match i32::try_from(index) {
			Ok(sys::AMEDIACODEC_INFO_TRY_AGAIN_LATER) => Ok(Dequeued::Nothing),
			Ok(sys::AMEDIACODEC_INFO_OUTPUT_FORMAT_CHANGED | sys::AMEDIACODEC_INFO_OUTPUT_BUFFERS_CHANGED) => {
				Ok(Dequeued::Changed)
			}
			_ => Err(Error::Codec(format!(
				"failed to dequeue an output buffer: media status {index}"
			))),
		}
	}

	/// Copies the bytes of an output buffer. A codec with a surface has none.
	pub(super) fn read(&self, output: &Output) -> Result<Bytes, Error> {
		if output.is_empty() {
			// A marker may have no buffer behind it.
			return Ok(Bytes::new());
		}
		let mut len = 0;
		// SAFETY: the handle is live, and `len` is writable.
		let data = unsafe { sys::AMediaCodec_getOutputBuffer(self.0.as_ptr(), output.index, &mut len) };
		let data = owned(data, "get an output buffer")?;
		check_buffer_len(len)?;
		// SAFETY: the codec gave out `len` bytes, which it does not write until the buffer
		// is released, and that takes `output`.
		let data = unsafe { std::slice::from_raw_parts(data.as_ptr(), len) };
		let (offset, size) = (output.info.offset, output.info.size);
		usize::try_from(offset)
			.ok()
			.zip(usize::try_from(size).ok())
			.and_then(|(offset, size)| data.get(offset..offset.checked_add(size)?))
			.map(Bytes::copy_from_slice)
			.ok_or_else(|| {
				Error::Codec(format!(
					"MediaCodec placed {size} bytes at {offset} in a {len} byte buffer"
				))
			})
	}

	/// Gives an output buffer back, rendering its picture into the reader if `render`.
	pub(super) fn release(&self, output: Output, render: bool) -> Result<(), Error> {
		// SAFETY: the handle is live, and the NDK checks the index.
		let status = unsafe { sys::AMediaCodec_releaseOutputBuffer(self.0.as_ptr(), output.index, render) };
		check(status, "release an output buffer")
	}

	pub(super) fn set(&self, key: &CStr, value: i32) -> Result<(), Error> {
		let mut params = Format::new()?;
		params.set_i32(key, value);
		// SAFETY: both handles are live, and the codec copies the parameters.
		let status = unsafe { sys::AMediaCodec_setParameters(self.0.as_ptr(), params.0.as_ptr()) };
		check(status, "set a codec parameter")
	}
}

impl Drop for Codec {
	fn drop(&mut self) {
		// SAFETY: this is the only owner. Nothing can be done about a codec that fails to
		// stop, and its memory is released regardless.
		unsafe { sys::AMediaCodec_delete(self.0.as_ptr()) };
	}
}

/// Counts images as they reach the reader, which happens on another thread some
/// time after the codec's output buffer is released.
#[derive(Default)]
struct Arrivals {
	count: Mutex<u64>,
	changed: Condvar,
}

/// Images for the GPU to sample and the CPU to read.
#[cfg_attr(
	target_pointer_width = "64",
	expect(
		clippy::unnecessary_cast,
		reason = "`c_ulong` is only as wide as `u64` on 64-bit Android"
	)
)]
pub(super) const USAGE: u64 = (sys::AHardwareBuffer_UsageFlags::AHARDWAREBUFFER_USAGE_GPU_SAMPLED_IMAGE.0
	| sys::AHardwareBuffer_UsageFlags::AHARDWAREBUFFER_USAGE_CPU_READ_OFTEN.0) as u64;

/// The reader every decoded picture is a slot of.
pub(super) struct Reader {
	handle: NonNull<sys::AImageReader>,
	/// The context of the image listener, which only ever takes shared references to it.
	arrivals: Arc<Arrivals>,
}

// SAFETY: the NDK serializes the `AImageReader` calls (acquire, delete) on the
// reader's own lock (AOSP `media/ndk/NdkImageReader.cpp`), so any thread may make
// them and the last owner may drop it. `Arrivals` is `Send + Sync`.
unsafe impl Send for Reader {}
// SAFETY: as above.
unsafe impl Sync for Reader {}

/// The outcome of looking for the next image.
pub(super) enum Acquired {
	Image(Image),
	/// None has arrived.
	Nothing,
	/// Every slot is taken.
	Full,
}

impl Reader {
	/// Creates a reader of `slots` 4:2:0 pictures.
	pub(super) fn new(width: i32, height: i32, slots: i32) -> Result<Arc<Self>, Error> {
		let mut handle = ptr::null_mut();
		// SAFETY: `handle` is writable, and receives an owned handle.
		let status = unsafe {
			sys::AImageReader_newWithUsage(
				width,
				height,
				sys::AIMAGE_FORMATS::AIMAGE_FORMAT_YUV_420_888.0 as i32,
				USAGE,
				slots,
				&mut handle,
			)
		};
		check(status, "create the ImageReader")?;
		// From here on, dropping `reader` deletes the handle.
		let reader = Self {
			handle: owned(handle, "create the ImageReader")?,
			arrivals: Arc::default(),
		};

		let mut listener = sys::AImageReader_ImageListener {
			context: Arc::as_ptr(&reader.arrivals).cast_mut().cast(),
			onImageAvailable: Some(on_image),
		};
		// SAFETY: the handle is live, and the NDK copies the listener. `arrivals` stays put
		// in its `Arc` and outlives every call: `reader` drops it after deleting the
		// handle, which joins the listener's thread first.
		let status = unsafe { sys::AImageReader_setImageListener(reader.handle.as_ptr(), &mut listener) };
		check(status, "register the image listener")?;

		// Android requires one if a caller may acquire a buffer beyond its image. The
		// caller's own reference keeps the memory, so there is nothing to do in it.
		let mut listener = sys::AImageReader_BufferRemovedListener {
			context: ptr::null_mut(),
			onBufferRemoved: Some(on_buffer_removed),
		};
		// SAFETY: the handle is live, the NDK copies the listener, and it has no context.
		let status = unsafe { sys::AImageReader_setBufferRemovedListener(reader.handle.as_ptr(), &mut listener) };
		check(status, "register the buffer removal listener")?;
		Ok(Arc::new(reader))
	}

	/// The window that produces the reader's images, valid as long as the reader.
	fn window(&self) -> Result<*mut sys::ANativeWindow, Error> {
		let mut window = ptr::null_mut();
		// SAFETY: the handle is live, and `window` is writable.
		let status = unsafe { sys::AImageReader_getWindow(self.handle.as_ptr(), &mut window) };
		check(status, "get the ImageReader window")?;
		owned(window, "get the ImageReader window").map(NonNull::as_ptr)
	}

	/// Takes the oldest image that has arrived.
	pub(super) fn acquire(self: &Arc<Self>) -> Result<Acquired, Error> {
		let mut image = ptr::null_mut();
		// SAFETY: the handle is live, and `image` is writable, receiving an owned handle.
		match unsafe { sys::AImageReader_acquireNextImage(self.handle.as_ptr(), &mut image) } {
			sys::media_status_t::AMEDIA_IMGREADER_NO_BUFFER_AVAILABLE => Ok(Acquired::Nothing),
			sys::media_status_t::AMEDIA_IMGREADER_MAX_IMAGES_ACQUIRED => Ok(Acquired::Full),
			status => {
				check(status, "acquire an image")?;
				Ok(Acquired::Image(Image {
					handle: owned(image, "acquire an image")?,
					_reader: self.clone(),
				}))
			}
		}
	}

	/// How many images have arrived, wrapping.
	pub(super) fn arrived(&self) -> u64 {
		*self.arrivals.count.lock().unwrap_or_else(PoisonError::into_inner)
	}

	/// Waits for an image after the first `seen`, returning whether one came.
	pub(super) fn wait(&self, seen: u64, timeout: Duration) -> bool {
		let count = self.arrivals.count.lock().unwrap_or_else(PoisonError::into_inner);
		let (count, _) = self
			.arrivals
			.changed
			.wait_timeout_while(count, timeout, |count| *count == seen)
			.unwrap_or_else(PoisonError::into_inner);
		*count != seen
	}
}

impl Drop for Reader {
	fn drop(&mut self) {
		// SAFETY: this is the only owner, and every `Image` holds a reference to it, so
		// none is left. It joins the listener's thread, so `arrivals` is unused after.
		unsafe { sys::AImageReader_delete(self.handle.as_ptr()) };
	}
}

unsafe extern "C" fn on_image(context: *mut c_void, _: *mut sys::AImageReader) {
	if context.is_null() {
		return;
	}
	// SAFETY: `Reader::new` registered its `Arrivals`, which outlive the listener and are
	// only ever shared.
	let arrivals = unsafe { &*context.cast_const().cast::<Arrivals>() };
	let mut count = arrivals.count.lock().unwrap_or_else(PoisonError::into_inner);
	*count = count.wrapping_add(1);
	arrivals.changed.notify_all();
}

unsafe extern "C" fn on_buffer_removed(_: *mut c_void, _: *mut sys::AImageReader, _: *mut sys::AHardwareBuffer) {}

/// An acquired image, keeping its slot from being written until it is dropped.
pub(super) struct Image {
	handle: NonNull<sys::AImage>,
	/// Released after the image is deleted: deleting the reader invalidates it, and
	/// `Decoder::held` counts readers, so its slot has to be free by then.
	_reader: Arc<Reader>,
}

// SAFETY: an `AImage` is an owned handle to one slot, not tied to a thread, and the
// reader is `Send + Sync`. Not `Sync`: reading a plane may lock the buffer on first
// use, which the NDK does not document as safe from two threads at once.
unsafe impl Send for Image {}

// SAFETY: `Image` is `Send`, and `buffer` is only handed out.
unsafe impl Send for super::RetainedImage {}

impl Image {
	pub(super) fn width(&self) -> Result<i32, Error> {
		// SAFETY: the handle is live.
		get("read an image width", |out| unsafe {
			sys::AImage_getWidth(self.handle.as_ptr(), out)
		})
	}

	pub(super) fn height(&self) -> Result<i32, Error> {
		// SAFETY: the handle is live.
		get("read an image height", |out| unsafe {
			sys::AImage_getHeight(self.handle.as_ptr(), out)
		})
	}

	/// The crop's left, top, right, and bottom.
	pub(super) fn crop(&self) -> Result<(i32, i32, i32, i32), Error> {
		let mut crop = sys::AImageCropRect {
			left: 0,
			top: 0,
			right: 0,
			bottom: 0,
		};
		// SAFETY: the handle is live, and `crop` is writable.
		let status = unsafe { sys::AImage_getCropRect(self.handle.as_ptr(), &mut crop) };
		check(status, "read an image crop")?;
		Ok((crop.left, crop.top, crop.right, crop.bottom))
	}

	/// The presentation time in nanoseconds.
	pub(super) fn time(&self) -> Result<i64, Error> {
		// SAFETY: the handle is live.
		get("read an image timestamp", |out| unsafe {
			sys::AImage_getTimestamp(self.handle.as_ptr(), out)
		})
	}

	/// The image's own `AHardwareBuffer`, valid as long as the image.
	pub(super) fn buffer(&self) -> Result<NonNull<c_void>, Error> {
		let mut buffer = ptr::null_mut();
		// SAFETY: the handle is live, and `buffer` is writable.
		let status = unsafe { sys::AImage_getHardwareBuffer(self.handle.as_ptr(), &mut buffer) };
		check(status, "get an image's AHardwareBuffer")?;
		owned(buffer.cast(), "get an image's AHardwareBuffer")
	}

	pub(super) fn plane(&self, index: i32) -> Result<Plane<'_>, Error> {
		let image = self.handle.as_ptr();
		let size = |value: i32, what: &str| {
			usize::try_from(value).map_err(|_| Error::Codec(format!("image plane {index} has the {what} {value}")))
		};
		let (mut data, mut len) = (ptr::null_mut(), 0);
		// SAFETY: the handle is live, and both are writable.
		let status = unsafe { sys::AImage_getPlaneData(image, index, &mut data, &mut len) };
		check(status, "read an image plane")?;
		let data = owned(data, "read an image plane")?;
		// SAFETY: the NDK mapped `len` bytes for reading until the image is deleted, and
		// nothing writes to an acquired slot.
		let data = unsafe { std::slice::from_raw_parts(data.as_ptr(), size(len, "length")?) };
		// SAFETY: the handle is live.
		let row = get("read an image row stride", |out| unsafe {
			sys::AImage_getPlaneRowStride(image, index, out)
		})?;
		// SAFETY: the handle is live.
		let pixel = get("read an image pixel stride", |out| unsafe {
			sys::AImage_getPlanePixelStride(image, index, out)
		})?;
		Ok(Plane {
			data,
			row: size(row, "row stride")?,
			pixel: size(pixel, "pixel stride")?,
		})
	}
}

impl Drop for Image {
	fn drop(&mut self) {
		// SAFETY: this is the only owner, and the reader is still live.
		unsafe { sys::AImage_delete(self.handle.as_ptr()) };
	}
}

#[cfg(test)]
mod test;
