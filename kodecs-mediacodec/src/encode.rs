//! Android MediaCodec H.264/H.265 encoding.

use std::num::NonZeroU32;

use crate::{Config, EncodedFrame, Error, platform};

/// A borrowed planar 8-bit 4:2:0 picture.
///
/// A plane may end at the last sample of its last row, without that row's padding.
#[derive(Clone, Copy, Debug)]
pub struct I420<'a> {
	/// Luma plane, with `stride_y` bytes per row.
	pub y: &'a [u8],
	/// Blue-difference chroma plane, with `stride_u` bytes per row.
	pub u: &'a [u8],
	/// Red-difference chroma plane, with `stride_v` bytes per row.
	pub v: &'a [u8],
	/// Luma row stride.
	pub stride_y: usize,
	/// U row stride.
	pub stride_u: usize,
	/// V row stride.
	pub stride_v: usize,
}

impl<'a> I420<'a> {
	/// Constructs a tightly packed I420 picture.
	pub fn packed(width: NonZeroU32, height: NonZeroU32, y: &'a [u8], u: &'a [u8], v: &'a [u8]) -> Result<Self, Error> {
		let (w, h) = (width.get() as usize, height.get() as usize);
		let frame = Self {
			y,
			u,
			v,
			stride_y: w,
			stride_u: w / 2,
			stride_v: w / 2,
		};
		frame.validate(w, h)?;
		// `validate` read this many bytes, so neither product overflows.
		if y.len() != w * h || u.len() != w * h / 4 || v.len() != w * h / 4 {
			return Err(Error::InvalidConfig(
				"I420 plane lengths do not match the picture dimensions".into(),
			));
		}
		Ok(frame)
	}

	/// Checks that every visible sample of a `width` x `height` picture is present.
	pub(crate) fn validate(&self, width: usize, height: usize) -> Result<(), Error> {
		if width == 0 || height == 0 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
			return Err(Error::InvalidConfig(
				"4:2:0 pictures need even, non-zero dimensions".into(),
			));
		}
		let holds = |plane: &[u8], stride: usize, columns: usize, rows: usize| {
			let needed = (rows - 1).checked_mul(stride).and_then(|n| n.checked_add(columns));
			stride >= columns && needed.is_some_and(|needed| plane.len() >= needed)
		};
		if !holds(self.y, self.stride_y, width, height)
			|| !holds(self.u, self.stride_u, width / 2, height / 2)
			|| !holds(self.v, self.stride_v, width / 2, height / 2)
		{
			return Err(Error::InvalidConfig(
				"I420 plane strides or lengths are too small".into(),
			));
		}
		Ok(())
	}
}

/// A MediaCodec encoder.
///
/// After each [`encode`](Self::encode), call [`receive`](Self::receive) until it
/// returns `None`. After the last picture, call [`finish`](Self::finish) and do
/// the same.
pub struct Encoder {
	inner: platform::Encoder,
}

impl Encoder {
	/// Opens an encoder. Width and height must be even.
	pub fn new(config: Config) -> Result<Self, Error> {
		Ok(Self {
			inner: platform::Encoder::new(config)?,
		})
	}

	/// Queues one picture. Its access unit comes back with `timestamp` unchanged.
	/// `keyframe` asks for a keyframe here.
	pub fn encode(&mut self, frame: I420<'_>, timestamp: u64, keyframe: bool) -> Result<(), Error> {
		self.inner.encode(frame, timestamp, keyframe)
	}

	/// Receives the next access unit.
	///
	/// `None` means none has completed yet or, after [`finish`](Self::finish),
	/// that the stream is over.
	pub fn receive(&mut self) -> Result<Option<EncodedFrame>, Error> {
		self.inner.receive()
	}

	/// Ends the input stream and waits for every delayed access unit, leaving them
	/// for [`receive`](Self::receive).
	pub fn finish(&mut self) -> Result<(), Error> {
		self.inner.finish()
	}

	/// Changes the target bitrate without reopening the codec.
	pub fn set_bitrate(&mut self, bitrate: NonZeroU32) -> Result<(), Error> {
		self.inner.set_bitrate(bitrate)
	}
}

#[cfg(test)]
mod test;
