use crate::{Error, I420, Nv12, Packed, Plane, Size, Yuv, api};
use core::fmt;

pub use api::Filter;

/// Resizes 4:2:0 images from one even size to another.
pub struct YuvScaler(api::YuvScaler);

impl fmt::Debug for YuvScaler {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let (luma, chroma) = self.0.orders();
		f.debug_struct("YuvScaler")
			.field("luma", &luma)
			.field("chroma", &chroma)
			.finish_non_exhaustive()
	}
}

impl Clone for YuvScaler {
	fn clone(&self) -> Self {
		Self(self.0.copy().expect("out of memory cloning YUV scaler"))
	}
}

impl YuvScaler {
	/// Compute the weights and allocate scratch. Both sides must be nonzero, even, and no larger than 65536.
	pub fn new(src: Size, dst: Size, filter: Filter) -> Result<Self, Error> {
		api::YuvScaler::new(src, dst, filter).map(Self)
	}

	/// Resize I420 to I420.
	///
	/// ```compile_fail,E0308
	/// # use kodecs_yuv::{I420, Nv12, Plane, Size, YuvScaler, Filter};
	/// let mut scaler = YuvScaler::new(Size { width: 2, height: 2 }, Size { width: 2, height: 2 }, Filter::Bilinear).unwrap();
	/// let image = I420 { y: Plane { data: &[][..], stride: 2 }, cb: Plane { data: &[][..], stride: 1 }, cr: Plane { data: &[][..], stride: 1 } };
	/// let output = Nv12 { y: Plane { data: &mut [][..], stride: 2 }, uv: Plane { data: &mut [][..], stride: 2 } };
	/// scaler.scale_i420(image, output);
	/// ```
	///
	/// ```
	/// # use kodecs_yuv::{I420, Plane, Size, YuvScaler, Filter};
	/// let mut scaler = YuvScaler::new(Size { width: 2, height: 2 }, Size { width: 2, height: 2 }, Filter::Bilinear).unwrap();
	/// let image = I420 { y: Plane { data: &[][..], stride: 2 }, cb: Plane { data: &[][..], stride: 1 }, cr: Plane { data: &[][..], stride: 1 } };
	/// let output = I420 { y: Plane { data: &mut [][..], stride: 2 }, cb: Plane { data: &mut [][..], stride: 1 }, cr: Plane { data: &mut [][..], stride: 1 } };
	/// let _ = scaler.scale_i420(image, output);
	/// ```
	pub fn scale_i420(&mut self, src: I420<&[u8]>, dst: I420<&mut [u8]>) -> Result<(), Error> {
		self.0.scale(Yuv::I420(src).into(), Yuv::I420(dst).into())
	}

	/// Resize NV12 to NV12.
	///
	/// ```compile_fail,E0308
	/// # use kodecs_yuv::{Nv12, Plane, Size, Yuyv, YuvScaler, Filter};
	/// let mut scaler = YuvScaler::new(Size { width: 2, height: 2 }, Size { width: 2, height: 2 }, Filter::Bilinear).unwrap();
	/// let image = Nv12 { y: Plane { data: &[][..], stride: 2 }, uv: Plane { data: &[][..], stride: 2 } };
	/// let output = Yuyv { plane: Plane { data: &mut [][..], stride: 4 } };
	/// scaler.scale_nv12(image, output);
	/// ```
	///
	/// ```
	/// # use kodecs_yuv::{Nv12, Plane, Size, YuvScaler, Filter};
	/// let mut scaler = YuvScaler::new(Size { width: 2, height: 2 }, Size { width: 2, height: 2 }, Filter::Bilinear).unwrap();
	/// let image = Nv12 { y: Plane { data: &[][..], stride: 2 }, uv: Plane { data: &[][..], stride: 2 } };
	/// let output = Nv12 { y: Plane { data: &mut [][..], stride: 2 }, uv: Plane { data: &mut [][..], stride: 2 } };
	/// let _ = scaler.scale_nv12(image, output);
	/// ```
	pub fn scale_nv12(&mut self, src: Nv12<&[u8]>, dst: Nv12<&mut [u8]>) -> Result<(), Error> {
		self.0.scale(Yuv::Nv12(src).into(), Yuv::Nv12(dst).into())
	}
}

/// Resizes packed RGB pixels from any nonzero size to another.
pub struct PackedScaler(api::PackedScaler);

impl fmt::Debug for PackedScaler {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("PackedScaler")
			.field("order", &self.0.order())
			.finish_non_exhaustive()
	}
}

impl Clone for PackedScaler {
	fn clone(&self) -> Self {
		Self(self.0.copy().expect("out of memory cloning packed scaler"))
	}
}

impl PackedScaler {
	/// Compute the weights. No side may be zero or above 65536.
	pub fn new(src: Size, dst: Size, filter: Filter) -> Result<Self, Error> {
		api::PackedScaler::new(src, dst, filter).map(Self)
	}

	/// Resize packed pixels. Each channel is filtered by itself, so colour behind partly transparent alpha has to be premultiplied.
	pub fn scale(&mut self, src: Plane<&[u8]>, dst: Plane<&mut [u8]>, layout: Packed) -> Result<(), Error> {
		self.0.scale(src.into(), dst.into(), layout)
	}
}

#[cfg(test)]
mod test;
