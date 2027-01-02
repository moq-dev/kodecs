//! Translate the Rust API and NDK's uninitialized input storage to the Rattle core.

use std::mem::MaybeUninit;

pub(crate) use crate::api::Window;
use crate::api::{self, Invalid, PictureError};
use crate::encode::I420;
use crate::{Color, Config, Error, FrameRate, Matrix, Primaries};

pub(crate) fn dimensions(config: &Config) -> Result<(i32, i32), Error> {
	api::integer(config.width.get())
		.zip(api::integer(config.height.get()))
		.ok_or_else(|| Error::InvalidConfig("dimensions exceed Android's range".into()))
}

pub(crate) fn max_access_unit(config: &Config) -> Result<i32, Error> {
	api::max_access_unit(config.width.get(), config.height.get())
		.ok_or_else(|| Error::InvalidConfig("the picture exceeds Android's input buffer range".into()))
}

pub(crate) fn check_encoder(config: &Config) -> Result<i32, Error> {
	let (width, height) = (config.width.get(), config.height.get());
	api::encoder(
		width,
		height,
		config.framerate.numerator.get(),
		config.framerate.denominator.get(),
		config.keyframe_interval.as_nanos(),
		usize::MAX,
	)
	.map_err(|error| {
		Error::InvalidConfig(match error {
			Invalid::Dimensions => format!("4:2:0 encoding needs even dimensions, not {width}x{height}"),
			Invalid::Size => "the picture exceeds the address space".into(),
			Invalid::Rate => "the frame rate exceeds one picture per microsecond".into(),
			_ => "the keyframe interval exceeds Android's range".into(),
		})
	})
}

pub(crate) fn bitrate(bitrate: std::num::NonZeroU32) -> Result<i32, Error> {
	api::integer(bitrate.get()).ok_or_else(|| Error::InvalidConfig("the bitrate exceeds Android's range".into()))
}

pub(crate) fn color_standard(color: Color) -> Result<i32, Error> {
	// H.273 primaries and matrix codes.
	let primaries = match color.primaries {
		Primaries::Bt709 => 1,
		Primaries::Bt470bg => 5,
		Primaries::Smpte170m => 6,
		Primaries::Bt2020 => 9,
	};
	let matrix = match color.matrix {
		Matrix::Bt601 => 6,
		Matrix::Bt709 => 1,
		Matrix::Bt2020 => 9,
	};
	api::color_standard(primaries, matrix).ok_or(Error::Unsupported(
		"Android has no color standard for these primaries and matrix",
	))
}

pub(crate) fn sample_time(index: u64, rate: FrameRate) -> Result<i64, Error> {
	api::sample_time(index, rate.numerator.get(), rate.denominator.get())
		.ok_or_else(|| Error::InvalidConfig("the stream outlasts MediaCodec's clock".into()))
}

/// Initialize storage owned by an NDK input slot.
pub(crate) fn copy(out: &mut [MaybeUninit<u8>], from: &[u8]) {
	debug_assert_eq!(out.len(), from.len());
	for (out, from) in out.iter_mut().zip(from) {
		out.write(*from);
	}
}

/// The stride and slice height must both be present on the input format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Layout {
	stride: usize,
	rows: usize,
}

impl Layout {
	pub(crate) fn new(stride: Option<i32>, rows: Option<i32>, width: usize, height: usize) -> Result<Self, Error> {
		api::layout(stride, rows, width, height)
			.map(|(stride, rows)| Self { stride, rows })
			.ok_or_else(|| {
				Error::Codec(format!(
					"MediaCodec takes {width}x{height} pictures with the stride {stride:?} and slice height {rows:?}"
				))
			})
	}

	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn stride(&self) -> usize {
		self.stride
	}

	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn rows(&self) -> usize {
		self.rows
	}
}

/// Initialize just the submitted prefix. Rattle supplies the plane boundary,
/// every source row and the samples to repeat in the padding. Writing directly
/// into MaybeUninit avoids reading stale device bytes or staging a second frame.
pub(crate) fn fill_nv12(
	buffer: &mut [MaybeUninit<u8>],
	frame: I420<'_>,
	width: usize,
	height: usize,
	Layout { stride, rows }: Layout,
) -> Result<usize, Error> {
	frame.validate(width, height)?;
	let invalid = || Error::InvalidConfig("the picture exceeds the address space".into());
	let (start, needed) = api::nv12(width, height, stride, rows).ok_or_else(invalid)?;
	let capacity = buffer.len();
	let buffer = buffer
		.get_mut(..needed)
		.ok_or_else(|| Error::Codec(format!("MediaCodec input buffer is {capacity} bytes, needs {needed}")))?;
	let (luma, chroma) = buffer.split_at_mut(start);
	for (y, out) in luma.chunks_exact_mut(stride).enumerate() {
		let (row, edge) = api::source_row(frame.y, frame.stride_y, width, height, y, false).ok_or_else(invalid)?;
		let (out, padding) = out.split_at_mut(width);
		copy(out, row);
		padding.fill(MaybeUninit::new(edge));
	}
	for (y, out) in chroma.chunks_mut(stride).enumerate() {
		let (u, last_u) = api::source_row(frame.u, frame.stride_u, width, height, y, true).ok_or_else(invalid)?;
		let (v, last_v) = api::source_row(frame.v, frame.stride_v, width, height, y, true).ok_or_else(invalid)?;
		let (out, padding) = out.split_at_mut(width);
		for (pair, (u, v)) in out.as_chunks_mut::<2>().0.iter_mut().zip(u.iter().zip(v)) {
			pair[0].write(*u);
			pair[1].write(*v);
		}
		// Fill whole UV pairs together. An odd device stride ends on U.
		let (pairs, tail) = padding.as_chunks_mut::<2>();
		pairs.fill([MaybeUninit::new(last_u), MaybeUninit::new(last_v)]);
		if let Some(byte) = tail.first_mut() {
			byte.write(last_u);
		}
	}
	Ok(needed)
}

pub(crate) fn visible(width: i32, height: i32, crop: (i32, i32, i32, i32)) -> Result<Window, Error> {
	api::visible(width, height, crop.0, crop.1, crop.2, crop.3).map_err(|error| match error {
		PictureError::Odd => Error::Unsupported("4:2:0 pictures cannot be cropped at an odd origin"),
		_ => Error::Codec(format!(
			"MediaCodec produced a {width}x{height} image with the crop {crop:?}"
		)),
	})
}

/// One plane of an image. Interleaved U and V have a pixel stride of two.
#[derive(Clone, Copy)]
pub(crate) struct Plane<'a> {
	pub(crate) data: &'a [u8],
	pub(crate) row: usize,
	pub(crate) pixel: usize,
}

pub(crate) fn read_i420(planes: [Plane<'_>; 3], window: Window) -> Result<Vec<u8>, Error> {
	let mut out = Vec::new();
	for (index, plane) in planes.into_iter().enumerate() {
		api::gather(plane.data, plane.row, plane.pixel, window, index != 0, &mut out).map_err(|error| match error {
			PictureError::Memory => Error::OutOfMemory,
			_ => Error::Codec(format!(
				"an image plane of {} bytes, row stride {}, and pixel stride {} cannot hold {window:?}",
				plane.data.len(),
				plane.row,
				plane.pixel
			)),
		})?;
	}
	Ok(out)
}

#[cfg(test)]
#[expect(unsafe_code, reason = "read the bytes initialized by fill_nv12")]
mod test;
