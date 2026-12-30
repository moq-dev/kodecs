//! The arithmetic behind the Android shell, kept free of the NDK so host tests
//! cover it: configuration checks, sample layouts, and the codec-side clock.

use std::mem::MaybeUninit;

use crate::encode::I420;
use crate::{Color, Config, Error, FrameRate, Matrix, Primaries};

/// The configured size as MediaCodec takes it.
pub(crate) fn dimensions(config: &Config) -> Result<(i32, i32), Error> {
	match (config.width.get().try_into(), config.height.get().try_into()) {
		(Ok(width), Ok(height)) => Ok((width, height)),
		_ => Err(Error::InvalidConfig("dimensions exceed Android's range".into())),
	}
}

/// The largest access unit a decoder's input buffers have to take, in bytes.
///
/// Both standards cap an access unit by a minimum compression ratio of at least 2
/// against the raw 4:2:0 picture (H.264 table A-1, H.265 table A.9). A codec left to
/// choose sizes its buffers from the configured picture, which the stream may
/// exceed, so there is always room for 1920x1088.
pub(crate) fn max_access_unit(config: &Config) -> Result<i32, Error> {
	let samples = |width: u32, height: u32| {
		u64::from(width)
			.next_multiple_of(16)
			.saturating_mul(u64::from(height).next_multiple_of(16))
	};
	let samples = samples(config.width.get(), config.height.get()).max(samples(1920, 1088));
	i32::try_from(samples / 4 * 3)
		.map_err(|_| Error::InvalidConfig("the picture exceeds Android's input buffer range".into()))
}

/// Checks what only an encoder needs from its configuration.
pub(crate) fn check_encoder(config: &Config) -> Result<(), Error> {
	let (width, height) = (config.width.get(), config.height.get());
	if !width.is_multiple_of(2) || !height.is_multiple_of(2) {
		return Err(Error::InvalidConfig(format!(
			"4:2:0 encoding needs even dimensions, not {width}x{height}"
		)));
	}
	if nv12_len(width as usize, height as usize).is_none() {
		return Err(Error::InvalidConfig("the picture exceeds the address space".into()));
	}
	// The codec's clock counts whole microseconds and has to advance every picture.
	if config.framerate.as_f64() > 1_000_000.0 {
		return Err(Error::InvalidConfig(
			"the frame rate exceeds one picture per microsecond".into(),
		));
	}
	Ok(())
}

/// The bitrate as MediaCodec takes it.
pub(crate) fn bitrate(bitrate: std::num::NonZeroU32) -> Result<i32, Error> {
	bitrate
		.get()
		.try_into()
		.map_err(|_| Error::InvalidConfig("the bitrate exceeds Android's range".into()))
}

/// `MediaFormat.COLOR_STANDARD_*`, which names primaries and matrix together. A
/// pair it has no name for is refused rather than signalled as its neighbour.
pub(crate) fn color_standard(color: Color) -> Result<i32, Error> {
	match (color.primaries, color.matrix) {
		(Primaries::Bt709, Matrix::Bt709) => Ok(1),
		(Primaries::Bt470bg, Matrix::Bt601) => Ok(2),
		(Primaries::Smpte170m, Matrix::Bt601) => Ok(4),
		(Primaries::Bt2020, Matrix::Bt2020) => Ok(6),
		_ => Err(Error::Unsupported(
			"Android has no color standard for these primaries and matrix",
		)),
	}
}

/// The codec-side time of picture `index`, in microseconds.
///
/// It is derived from the frame rate because the codec needs a clock that always
/// increases; the caller's timestamp is paired back on output.
pub(crate) fn sample_time(index: u64, rate: FrameRate) -> Result<i64, Error> {
	let micros =
		u128::from(index) * u128::from(rate.denominator().get()) * 1_000_000 / u128::from(rate.numerator().get());
	i64::try_from(micros).map_err(|_| Error::InvalidConfig("the stream outlasts MediaCodec's clock".into()))
}

fn nv12_len(width: usize, height: usize) -> Option<usize> {
	let luma = width.checked_mul(height)?;
	luma.checked_add(luma / 2)
}

/// Initializes `out` from the equally long `from`.
pub(crate) fn copy(out: &mut [MaybeUninit<u8>], from: &[u8]) {
	debug_assert_eq!(out.len(), from.len());
	for (out, from) in out.iter_mut().zip(from) {
		out.write(*from);
	}
}

/// Writes `frame` into a codec input buffer as tightly packed NV12, returning its
/// length.
pub(crate) fn fill_nv12(
	buffer: &mut [MaybeUninit<u8>],
	frame: I420<'_>,
	width: usize,
	height: usize,
) -> Result<usize, Error> {
	frame.validate(width, height)?;
	let needed =
		nv12_len(width, height).ok_or_else(|| Error::InvalidConfig("the picture exceeds the address space".into()))?;
	let capacity = buffer.len();
	let Some(buffer) = buffer.get_mut(..needed) else {
		return Err(Error::Codec(format!(
			"MediaCodec input buffer is {capacity} bytes, needs {needed}"
		)));
	};
	let (luma, chroma) = buffer.split_at_mut(width * height);
	for (out, row) in luma.chunks_exact_mut(width).zip(frame.y.chunks(frame.stride_y)) {
		copy(out, &row[..width]);
	}
	let rows = frame.u.chunks(frame.stride_u).zip(frame.v.chunks(frame.stride_v));
	for (out, (u, v)) in chroma.chunks_exact_mut(width).zip(rows) {
		for (pair, (u, v)) in out.as_chunks_mut::<2>().0.iter_mut().zip(u.iter().zip(v)) {
			pair[0].write(*u);
			pair[1].write(*v);
		}
	}
	Ok(needed)
}

/// A rectangle of samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Window {
	pub(crate) left: u32,
	pub(crate) top: u32,
	pub(crate) width: u32,
	pub(crate) height: u32,
}

/// The visible part of an image, from its size and its `(left, top, right, bottom)`
/// crop. A decoder pads its buffers, so 1080 lines can arrive in 1088.
///
/// 4:2:0 chroma covers 2x2 samples, so the size is rounded down to even. An
/// all-zero crop means the image states none.
pub(crate) fn visible(width: i32, height: i32, crop: (i32, i32, i32, i32)) -> Result<Window, Error> {
	let (left, top, right, bottom) = if crop == (0, 0, 0, 0) {
		(0, 0, width, height)
	} else {
		crop
	};
	let invalid = || {
		Error::Codec(format!(
			"MediaCodec produced a {width}x{height} image with the crop {crop:?}"
		))
	};
	if left < 0 || top < 0 || right > width || bottom > height || right < left || bottom < top {
		return Err(invalid());
	}
	let window = Window {
		left: left as u32,
		top: top as u32,
		width: (right - left) as u32 & !1,
		height: (bottom - top) as u32 & !1,
	};
	if window.width == 0 || window.height == 0 {
		return Err(invalid());
	}
	Ok(window)
}

/// One plane of an image: its bytes, the bytes between rows, and the bytes between
/// neighbouring samples (2 where the device interleaves U and V).
#[derive(Clone, Copy)]
pub(crate) struct Plane<'a> {
	pub(crate) data: &'a [u8],
	pub(crate) row: usize,
	pub(crate) pixel: usize,
}

impl Plane<'_> {
	/// Appends the samples in `window` to `out`, tightly packed.
	///
	/// Android maps a plane only up to its last sample, so the last row is not
	/// expected to be padded to the stride.
	fn gather(&self, window: Window, out: &mut Vec<u8>) -> Result<(), Error> {
		let [left, top, width, height] =
			[window.left, window.top, window.width, window.height].map(|value| value as usize);
		let span = (width - 1).checked_mul(self.pixel).and_then(|n| n.checked_add(1));
		for row in top..top + height {
			let samples = row
				.checked_mul(self.row)
				.and_then(|start| start.checked_add(left.checked_mul(self.pixel)?))
				.and_then(|start| self.data.get(start..start.checked_add(span?)?));
			let (Some(samples), 1..) = (samples, self.pixel) else {
				return Err(Error::Codec(format!(
					"an image plane of {} bytes, row stride {}, and pixel stride {} cannot hold {window:?}",
					self.data.len(),
					self.row,
					self.pixel
				)));
			};
			if self.pixel == 1 {
				out.extend_from_slice(samples);
			} else {
				out.extend(samples.iter().step_by(self.pixel));
			}
		}
		Ok(())
	}
}

/// Copies the visible window of a Y, U, V image into packed I420.
pub(crate) fn read_i420(planes: [Plane<'_>; 3], window: Window) -> Result<Vec<u8>, Error> {
	let chroma = Window {
		left: window.left / 2,
		top: window.top / 2,
		width: window.width / 2,
		height: window.height / 2,
	};
	let mut out = Vec::new();
	for (plane, window) in planes.iter().zip([window, chroma, chroma]) {
		out.reserve(window.width as usize * window.height as usize);
		plane.gather(window, &mut out)?;
	}
	Ok(out)
}

#[cfg(test)]
mod test;
