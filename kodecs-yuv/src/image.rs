use crate::api;
use core::fmt;

pub use api::{Color, Error, Matrix, Packed, Range, Size};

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

impl<'a> From<Plane<&'a [u8]>> for api::Plane<'a> {
	fn from(Plane { data, stride }: Plane<&'a [u8]>) -> Self {
		Self { data, stride }
	}
}

impl<'a> From<Plane<&'a mut [u8]>> for api::PlaneMut<'a> {
	fn from(Plane { data, stride }: Plane<&'a mut [u8]>) -> Self {
		Self { data, stride }
	}
}

impl<B: Default> Yuv<B> {
	fn planes(self) -> (api::Format, Plane<B>, Plane<B>, Plane<B>) {
		let empty = || Plane {
			data: B::default(),
			stride: 0,
		};
		match self {
			Self::I420(I420 { y, cb, cr }) => (api::Format::I420, y, cb, cr),
			Self::Nv12(Nv12 { y, uv }) => (api::Format::Nv12, y, uv, empty()),
			Self::Yuyv(Yuyv { plane }) => (api::Format::Yuyv, plane, empty(), empty()),
		}
	}
}

impl<'a> From<Yuv<&'a [u8]>> for api::Source<'a> {
	fn from(image: Yuv<&'a [u8]>) -> Self {
		let (format, y, u, v) = image.planes();
		Self {
			format,
			y: y.into(),
			u: u.into(),
			v: v.into(),
		}
	}
}

impl<'a> From<Yuv<&'a mut [u8]>> for api::Target<'a> {
	fn from(image: Yuv<&'a mut [u8]>) -> Self {
		let (format, y, u, v) = image.planes();
		Self {
			format,
			y: y.into(),
			u: u.into(),
			v: v.into(),
		}
	}
}

/// Convert packed RGB to YUV. Average chroma over 2×2 pixels (2×1 for YUYV).
pub fn from_rgb(size: Size, src: Plane<&[u8]>, layout: Packed, dst: Yuv<&mut [u8]>, color: Color) -> Result<(), Error> {
	api::from_rgb(size, src.into(), layout, dst.into(), color)
}

/// Convert YUV to packed RGB. Each chroma sample is shared by its luma block.
pub fn to_rgb(size: Size, src: Yuv<&[u8]>, dst: Plane<&mut [u8]>, layout: Packed, color: Color) -> Result<(), Error> {
	api::to_rgb(size, src.into(), dst.into(), layout, color)
}

fn repack_impl(size: Size, src: Yuv<&[u8]>, dst: Yuv<&mut [u8]>) -> Result<(), Error> {
	api::repack(size, src.into(), dst.into())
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
