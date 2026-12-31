use crate::api;
use core::fmt;

/// Visible dimensions in luma pixels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Size {
	pub width: usize,
	pub height: usize,
}

/// One plane. The distance between consecutive row starts is in bytes.
#[derive(Clone, Copy, Debug)]
pub struct Plane<B> {
	pub data: B,
	pub stride: usize,
}

/// Planar 4:2:0 pixels.
#[derive(Clone, Copy, Debug)]
pub struct I420<B> {
	pub y: Plane<B>,
	pub cb: Plane<B>,
	pub cr: Plane<B>,
}

/// Semi-planar 4:2:0 pixels.
#[derive(Clone, Copy, Debug)]
pub struct Nv12<B> {
	pub y: Plane<B>,
	pub uv: Plane<B>,
}

/// Packed 4:2:2 pixels in YUYV byte order.
#[derive(Clone, Copy, Debug)]
pub struct Yuyv<B> {
	pub plane: Plane<B>,
}

/// Plane order follows the name of the pixel format.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum Yuv<B> {
	I420(I420<B>),
	Nv12(Nv12<B>),
	Yuyv(Yuyv<B>),
}

/// RGB byte order. Alpha is ignored on input and set to 255 on output.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Packed {
	Rgba,
	Bgra,
	Rgb,
}

/// Coefficients for gamma-encoded RGB. BT.2020 uses non-constant luminance.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Matrix {
	Bt601,
	Bt709,
	Bt2020,
}

/// Limited uses Y 16..235 and Cb/Cr 16..240. Full uses 0..255.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Range {
	Limited,
	Full,
}

/// Matrix and quantization range for a conversion.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Color {
	pub matrix: Matrix,
	pub range: Range,
}

/// Why an image was refused. No destination plane is written on error.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
	Dimensions,
	Stride,
	Buffer,
	/// The allocator has no room for the weights or scratch of a scaler.
	Memory,
}

impl fmt::Display for Error {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(match self {
			Self::Dimensions => "invalid, too large or unrepresentable subsampled dimensions",
			Self::Stride => "row stride is smaller than the visible width",
			Self::Buffer => "plane ends before the last visible sample",
			Self::Memory => "out of memory for the scaler's weights or scratch",
		})
	}
}
impl std::error::Error for Error {}

impl Size {
	pub(crate) fn check(self, planar: bool) -> Result<(), Error> {
		if self.width == 0
			|| self.height == 0
			|| !self.width.is_multiple_of(2)
			|| (planar && !self.height.is_multiple_of(2))
		{
			return Err(Error::Dimensions);
		}
		Ok(())
	}
}

impl<B: AsRef<[u8]>> Plane<B> {
	pub(crate) fn check(&self, size: Size, bytes: usize) -> Result<(), Error> {
		let width = size.width.checked_mul(bytes).ok_or(Error::Dimensions)?;
		if self.stride < width {
			return Err(Error::Stride);
		}
		if (size.height - 1)
			.checked_mul(self.stride)
			.and_then(|n| n.checked_add(width))
			.is_none_or(|n| n > self.data.as_ref().len())
		{
			return Err(Error::Buffer);
		}
		Ok(())
	}
}

impl<B: AsRef<[u8]>> I420<B> {
	pub(crate) fn check(&self, size: Size) -> Result<(), Error> {
		size.check(true)?;
		let half = Size {
			width: size.width / 2,
			height: size.height / 2,
		};
		self.y.check(size, 1)?;
		self.cb.check(half, 1)?;
		self.cr.check(half, 1)
	}
}

impl<B: AsRef<[u8]>> Nv12<B> {
	pub(crate) fn check(&self, size: Size) -> Result<(), Error> {
		size.check(true)?;
		let half = Size {
			width: size.width / 2,
			height: size.height / 2,
		};
		self.y.check(size, 1)?;
		self.uv.check(half, 2)
	}
}

impl<B: AsRef<[u8]>> Yuyv<B> {
	pub(crate) fn check(&self, size: Size) -> Result<(), Error> {
		size.check(false)?;
		self.plane.check(size, 2)
	}
}

impl<B: AsRef<[u8]>> Yuv<B> {
	pub(crate) fn check(&self, size: Size) -> Result<(), Error> {
		match self {
			Self::I420(image) => image.check(size),
			Self::Nv12(image) => image.check(size),
			Self::Yuyv(image) => image.check(size),
		}
	}
}

impl<'a> Plane<&'a [u8]> {
	pub(crate) fn row(&self, y: usize, width: usize) -> &'a [u8] {
		&self.data[y * self.stride..][..width]
	}
}

impl Plane<&mut [u8]> {
	/// Rows `y` and `y + 1`.
	fn pair(&mut self, y: usize, width: usize) -> (&mut [u8], &mut [u8]) {
		let (top, bottom) = self.data[y * self.stride..].split_at_mut(self.stride);
		(&mut top[..width], &mut bottom[..width])
	}

	fn row_mut(&mut self, y: usize, width: usize) -> &mut [u8] {
		&mut self.data[y * self.stride..][..width]
	}
}

/// The rows of a YUV image that share a row of chroma, empty where the format has none.
struct Rows<B>(B, B, B, B);

impl<'a> Yuv<&'a [u8]> {
	fn rows(&self, y: usize, width: usize) -> Rows<&'a [u8]> {
		match self {
			Self::I420(image) => Rows(
				image.y.row(y, width),
				image.y.row(y + 1, width),
				image.cb.row(y / 2, width / 2),
				image.cr.row(y / 2, width / 2),
			),
			Self::Nv12(image) => Rows(
				image.y.row(y, width),
				image.y.row(y + 1, width),
				image.uv.row(y / 2, width),
				&[],
			),
			Self::Yuyv(image) => Rows(
				image.plane.row(y, 2 * width),
				image.plane.row(y + 1, 2 * width),
				&[],
				&[],
			),
		}
	}
}

impl Yuv<&mut [u8]> {
	fn rows_mut(&mut self, y: usize, width: usize) -> Rows<&mut [u8]> {
		match self {
			Self::I420(image) => {
				let (top, bottom) = image.y.pair(y, width);
				Rows(
					top,
					bottom,
					image.cb.row_mut(y / 2, width / 2),
					image.cr.row_mut(y / 2, width / 2),
				)
			}
			Self::Nv12(image) => {
				let (top, bottom) = image.y.pair(y, width);
				Rows(top, bottom, image.uv.row_mut(y / 2, width), &mut [])
			}
			Self::Yuyv(image) => Rows(image.plane.row_mut(y, 2 * width), &mut [], &mut [], &mut []),
		}
	}
}

impl<B> Yuv<B> {
	/// As the kernels number them.
	fn format(&self) -> u8 {
		match self {
			Self::I420(_) => 0,
			Self::Nv12(_) => 1,
			Self::Yuyv(_) => 2,
		}
	}
}

impl Packed {
	pub(crate) fn bytes(self) -> usize {
		if self == Self::Rgb { 3 } else { 4 }
	}
}
impl Color {
	fn code(self) -> u8 {
		2 * self.matrix as u8 + self.range as u8
	}
}

/// Convert packed RGB to YUV. Average chroma over 2×2 pixels (2×1 for YUYV).
pub fn from_rgb(
	size: Size,
	src: Plane<&[u8]>,
	layout: Packed,
	mut dst: Yuv<&mut [u8]>,
	color: Color,
) -> Result<(), Error> {
	dst.check(size)?;
	let bytes = layout.bytes();
	src.check(size, bytes)?;
	let format = dst.format();
	let step = if format == 2 { 1 } else { 2 };
	for y in (0..size.height).step_by(step) {
		let top = src.row(y, size.width * bytes);
		let bottom = src.row(y + step - 1, size.width * bytes);
		let Rows(luma, below, u, v) = dst.rows_mut(y, size.width);
		api::encode(
			top,
			bottom,
			luma,
			below,
			u,
			v,
			bytes,
			layout == Packed::Bgra,
			format,
			color.code(),
		);
	}
	Ok(())
}

/// Convert YUV to packed RGB. Each chroma sample is shared by its luma block.
pub fn to_rgb(
	size: Size,
	src: Yuv<&[u8]>,
	mut dst: Plane<&mut [u8]>,
	layout: Packed,
	color: Color,
) -> Result<(), Error> {
	src.check(size)?;
	let bytes = layout.bytes();
	dst.check(size, bytes)?;
	let half = size.width / 2;
	for y in 0..size.height {
		let (luma, u, v): (_, _, &[u8]) = match &src {
			Yuv::I420(image) => (
				image.y.row(y, size.width),
				image.cb.row(y / 2, half),
				image.cr.row(y / 2, half),
			),
			Yuv::Nv12(image) => (image.y.row(y, size.width), image.uv.row(y / 2, size.width), &[]),
			Yuv::Yuyv(image) => (image.plane.row(y, 2 * size.width), &[], &[]),
		};
		api::decode(
			luma,
			u,
			v,
			dst.row_mut(y, size.width * bytes),
			bytes,
			layout == Packed::Bgra,
			src.format(),
			color.code(),
		);
	}
	Ok(())
}

fn repack_impl(size: Size, src: Yuv<&[u8]>, mut dst: Yuv<&mut [u8]>) -> Result<(), Error> {
	src.check(size)?;
	dst.check(size)?;
	let (from, to) = (src.format(), dst.format());
	for y in (0..size.height).step_by(2) {
		let Rows(luma, below, u, v) = src.rows(y, size.width);
		let Rows(to_luma, to_below, to_u, to_v) = dst.rows_mut(y, size.width);
		api::repack(luma, below, u, v, to_luma, to_below, to_u, to_v, from, to);
	}
	Ok(())
}

/// Losslessly convert I420 to NV12.
pub fn i420_to_nv12(size: Size, src: I420<&[u8]>, dst: Nv12<&mut [u8]>) -> Result<(), Error> {
	repack_impl(size, Yuv::I420(src), Yuv::Nv12(dst))
}

/// Losslessly convert NV12 to I420.
pub fn nv12_to_i420(size: Size, src: Nv12<&[u8]>, dst: I420<&mut [u8]>) -> Result<(), Error> {
	repack_impl(size, Yuv::Nv12(src), Yuv::I420(dst))
}

/// Convert packed YUYV to I420 by averaging each two-row chroma block.
/// The height must be even.
pub fn yuyv_to_i420(size: Size, src: Yuyv<&[u8]>, dst: I420<&mut [u8]>) -> Result<(), Error> {
	repack_impl(size, Yuv::Yuyv(src), Yuv::I420(dst))
}

/// Convert packed YUYV to NV12 by averaging each two-row chroma block.
/// The height must be even.
pub fn yuyv_to_nv12(size: Size, src: Yuyv<&[u8]>, dst: Nv12<&mut [u8]>) -> Result<(), Error> {
	repack_impl(size, Yuv::Yuyv(src), Yuv::Nv12(dst))
}
