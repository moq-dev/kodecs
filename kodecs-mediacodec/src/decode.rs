//! Android MediaCodec H.264/H.265 decoding.

use std::ffi::c_void;
use std::num::NonZeroU32;
use std::ptr::NonNull;

use crate::{Config, DecodedFrame, Error, platform};

/// A decoded picture still in GPU memory, as an Android `AHardwareBuffer`.
///
/// It occupies one of the decoder's eight output slots until it is dropped, so
/// draw it and drop it. It may outlive the decoder and move between threads.
#[non_exhaustive]
pub struct HardwareFrame {
	/// The timestamp its access unit was submitted with, in microseconds.
	pub timestamp: u64,
	/// Horizontal offset of the visible picture within the buffer.
	pub left: u32,
	/// Vertical offset of the visible picture within the buffer.
	pub top: u32,
	/// Visible width in pixels, always even.
	pub width: NonZeroU32,
	/// Visible height in pixels, always even.
	pub height: NonZeroU32,
	pub(crate) image: platform::RetainedImage,
}

impl HardwareFrame {
	/// The borrowed `AHardwareBuffer*`, to import into EGL or Vulkan.
	///
	/// It is valid while this frame is held. `AHardwareBuffer_acquire` extends the
	/// life of the allocation but not of the picture: dropping the frame returns
	/// the slot to the decoder, which writes a later picture over it.
	pub fn as_ptr(&self) -> NonNull<c_void> {
		self.image.as_ptr()
	}

	/// Copies the visible picture into packed I420.
	pub fn read_i420(&self) -> Result<DecodedFrame, Error> {
		platform::RetainedImage::read_i420(self)
	}
}

/// A MediaCodec decoder.
///
/// After each [`decode`](Self::decode), call [`receive`](Self::receive) or
/// [`receive_hardware`](Self::receive_hardware) until it returns `None`. After
/// the last access unit, call [`finish`](Self::finish) and do the same. Both
/// receive methods take from the same sequence of pictures.
pub struct Decoder {
	inner: platform::Decoder,
}

impl Decoder {
	/// Opens a decoder. The stream's own size overrides the configured one.
	///
	/// Input buffers are sized once, for the configured size or 1920x1088 if that is
	/// larger. Configure the largest size expected, or open a new decoder for a
	/// stream that outgrows it: an access unit that does not fit is an error.
	pub fn new(config: Config) -> Result<Self, Error> {
		Ok(Self {
			inner: platform::Decoder::new(config)?,
		})
	}

	/// Queues one complete Annex-B access unit with its presentation timestamp in
	/// microseconds, at most `i64::MAX / 1_000`.
	///
	/// The first must be a keyframe carrying its parameter sets. On
	/// [`Error::Full`] the access unit was not taken: receive and drop frames,
	/// then submit it again.
	pub fn decode(&mut self, access_unit: &[u8], timestamp: u64) -> Result<(), Error> {
		self.inner.decode(access_unit, timestamp)
	}

	/// Receives the next picture as packed I420.
	///
	/// `None` means none has completed yet or, after [`finish`](Self::finish),
	/// that the stream is over.
	pub fn receive(&mut self) -> Result<Option<DecodedFrame>, Error> {
		self.receive_hardware()?.map(|frame| frame.read_i420()).transpose()
	}

	/// Receives the next picture without copying it.
	///
	/// `None` means none has completed yet or, after [`finish`](Self::finish),
	/// that the stream is over. Once finished this waits for the next picture or the
	/// end, failing with [`Error::Full`] if held frames leave no slot for a picture.
	pub fn receive_hardware(&mut self) -> Result<Option<HardwareFrame>, Error> {
		self.inner.receive()
	}

	/// Ends the input stream. The remaining pictures come from the receive methods.
	///
	/// On [`Error::Full`] the stream was not ended: receive and drop frames, then
	/// call this again.
	pub fn finish(&mut self) -> Result<(), Error> {
		self.inner.finish()
	}
}
