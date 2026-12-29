//! Importing a Linux DMA-BUF as a VA surface, without copying it.
//!
//! A [`DmaBuf`] describes an allocation some other API made (a PipeWire
//! producer, a camera, a V4L2 device, another VA-API context that exported
//! its surface) well enough for the driver to wrap it as a surface. The
//! surface reads the producer's memory directly: an encoder given one encodes
//! the producer's pixels, and a post-processor given one converts them, without
//! the frame passing through the CPU.
//!
//! The format is named the DRM way, which is what every producer of a DMA-BUF
//! speaks. [`Format`] maps it to byte order, which differs for packed
//! RGB (DRM names the channels in little-endian word order, VA-API in byte
//! order) and for planar 4:2:0 (`YU12` against `I420`).

use std::io::{Seek, SeekFrom};
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::Arc;

use crate::bindings;
use crate::{
	Color, Display, DrmPrimeSurfaceDescriptor, Surface, SurfaceMemoryDescriptor, UsageHint,
	VADRMPRIMESurfaceDescriptor, VA_FOURCC_ARGB, VA_FOURCC_BGRA, VA_FOURCC_BGRX, VA_FOURCC_I420, VA_FOURCC_NV12,
	VA_FOURCC_P010, VA_FOURCC_RGBA, VA_FOURCC_RGBX, VA_FOURCC_XRGB, VA_FOURCC_YUY2, VA_FOURCC_YV12, VA_RT_FORMAT_RGB32,
	VA_RT_FORMAT_YUV420, VA_RT_FORMAT_YUV420_10, VA_RT_FORMAT_YUV422,
};

/// Failure to describe or import a DMA-BUF.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
	/// The format has no known mapping to VA.
	#[error("unsupported DRM format {0:#010x}")]
	Unsupported(u32),
	/// Only a single object with a composed layer can become a [`DmaBuf`].
	#[error("expected one object and one layer, the export has {objects} and {layers}")]
	Layout { objects: usize, layers: usize },
	/// A PRIME layer holds between one and four planes.
	#[error("expected one to four DMA-BUF planes, got {0}")]
	Planes(usize),
	/// The size is empty or incompatible with the format's chroma subsampling.
	#[error("invalid {width}x{height} dimensions for DRM format {drm_format:#010x}")]
	Dimensions { drm_format: u32, width: u32, height: u32 },
	/// The visible picture does not fit the allocation.
	#[error("visible crop {visible:?} is outside coded surface {coded:?}")]
	Crop { visible: (u32, u32), coded: (u32, u32) },
	/// The driver refused the import or export.
	#[error("DMA-BUF driver failure: {0}")]
	Driver(#[from] crate::VaError),
}

/// A pixel layout, named in memory byte order for packed formats.
/// [`Self::drm_format`] returns the corresponding Linux DRM code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
#[repr(u32)]
pub enum Format {
	/// Luma followed by interleaved Cb, Cr (4:2:0).
	Nv12 = drm::NV12,
	/// 10-bit 4:2:0 in the high bits of little-endian words.
	P010 = drm::P010,
	/// Separate Y, Cb, Cr planes (4:2:0).
	I420 = drm::YUV420,
	/// Separate Y, Cr, Cb planes (4:2:0).
	Yv12 = drm::YVU420,
	/// Packed Y0, Cb, Y1, Cr (4:2:2).
	Yuyv = drm::YUYV,
	/// Blue, green, red, padding.
	Bgrx = drm::XRGB8888,
	/// Blue, green, red, alpha.
	Bgra = drm::ARGB8888,
	/// Red, green, blue, padding.
	Rgbx = drm::XBGR8888,
	/// Red, green, blue, alpha.
	Rgba = drm::ABGR8888,
	/// Padding, red, green, blue.
	Xrgb = drm::BGRX8888,
	/// Alpha, red, green, blue.
	Argb = drm::BGRA8888,
}

impl TryFrom<u32> for Format {
	type Error = Error;

	fn try_from(code: u32) -> Result<Self, Error> {
		Ok(match code {
			drm::NV12 => Self::Nv12,
			drm::P010 => Self::P010,
			drm::YUV420 => Self::I420,
			drm::YVU420 => Self::Yv12,
			drm::YUYV => Self::Yuyv,
			drm::XRGB8888 => Self::Bgrx,
			drm::ARGB8888 => Self::Bgra,
			drm::XBGR8888 => Self::Rgbx,
			drm::ABGR8888 => Self::Rgba,
			drm::BGRX8888 => Self::Xrgb,
			drm::BGRA8888 => Self::Argb,
			_ => return Err(Error::Unsupported(code)),
		})
	}
}

impl Format {
	/// The `DRM_FORMAT_*` code for [`DmaBuf::drm_format`].
	pub const fn drm_format(self) -> u32 {
		self as u32
	}

	pub(crate) fn fourcc(self) -> u32 {
		match self {
			Self::Nv12 => VA_FOURCC_NV12,
			Self::P010 => VA_FOURCC_P010,
			Self::I420 => VA_FOURCC_I420,
			Self::Yv12 => VA_FOURCC_YV12,
			Self::Yuyv => VA_FOURCC_YUY2,
			Self::Bgrx => VA_FOURCC_BGRX,
			Self::Bgra => VA_FOURCC_BGRA,
			Self::Rgbx => VA_FOURCC_RGBX,
			Self::Rgba => VA_FOURCC_RGBA,
			Self::Xrgb => VA_FOURCC_XRGB,
			Self::Argb => VA_FOURCC_ARGB,
		}
	}

	pub(crate) fn target(self) -> u32 {
		match self {
			Self::Nv12 | Self::I420 | Self::Yv12 => VA_RT_FORMAT_YUV420,
			Self::P010 => VA_RT_FORMAT_YUV420_10,
			Self::Yuyv => VA_RT_FORMAT_YUV422,
			Self::Bgrx | Self::Bgra | Self::Rgbx | Self::Rgba | Self::Xrgb | Self::Argb => VA_RT_FORMAT_RGB32,
		}
	}
}

/// One validated plane of an exported DRM layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ExportedPlane {
	/// Index into [`crate::decode::ExportedFrame::objects`].
	pub object_index: usize,
	/// Offset in bytes within that object.
	pub offset: u32,
	/// Bytes between adjacent rows.
	pub pitch: u32,
}

/// An exported DRM image, possibly one of several making up the picture.
#[derive(Debug)]
pub struct Layer {
	/// DRM code, preserved even for split layers with no whole-picture [`Format`].
	pub drm_format: u32,
	pub(crate) num_planes: usize,
	pub(crate) object_index: [u32; 4],
	pub(crate) offset: [u32; 4],
	pub(crate) pitch: [u32; 4],
}

impl Layer {
	/// Planes in format order. Every object index was checked at export.
	pub fn planes(&self) -> impl ExactSizeIterator<Item = ExportedPlane> + '_ {
		(0..self.num_planes).map(|i| ExportedPlane {
			object_index: self.object_index[i] as usize,
			offset: self.offset[i],
			pitch: self.pitch[i],
		})
	}
}

/// DRM fourcc codes for the supported formats.
///
/// These are the `DRM_FORMAT_*` values from `drm_fourcc.h`, which the VA-API
/// headers do not carry.
pub(crate) mod drm {
	const fn fourcc(code: &[u8; 4]) -> u32 {
		u32::from_le_bytes(*code)
	}

	/// Semi-planar 4:2:0, a luma plane and an interleaved Cb/Cr plane.
	pub const NV12: u32 = fourcc(b"NV12");
	/// Semi-planar 4:2:0 with 10 bits per sample in 16-bit words.
	pub const P010: u32 = fourcc(b"P010");
	/// Planar 4:2:0: luma, then Cb, then Cr.
	pub const YUV420: u32 = fourcc(b"YU12");
	/// Planar 4:2:0: luma, then Cr, then Cb.
	pub const YVU420: u32 = fourcc(b"YV12");
	/// Packed 4:2:2, `Y0 Cb Y1 Cr` in memory.
	pub const YUYV: u32 = fourcc(b"YUYV");
	/// Packed 32-bit, `B G R X` in memory.
	pub const XRGB8888: u32 = fourcc(b"XR24");
	/// Packed 32-bit, `B G R A` in memory.
	pub const ARGB8888: u32 = fourcc(b"AR24");
	/// Packed 32-bit, `R G B X` in memory.
	pub const XBGR8888: u32 = fourcc(b"XB24");
	/// Packed 32-bit, `R G B A` in memory.
	pub const ABGR8888: u32 = fourcc(b"AB24");
	/// Packed 32-bit, `X R G B` in memory.
	pub const BGRX8888: u32 = fourcc(b"BX24");
	/// Packed 32-bit, `A R G B` in memory.
	pub const BGRA8888: u32 = fourcc(b"BA24");
}

/// One plane of a DMA-BUF, within the single object holding them all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plane {
	/// Byte offset of the plane from the start of the object.
	pub offset: u32,
	/// Bytes between adjacent rows of the plane.
	pub pitch: u32,
}

/// An externally allocated DMA-BUF, described well enough to import as a surface.
///
/// One object holding every plane, which is what a VA-API decoder exports and
/// what a PipeWire producer negotiating a single modifier hands out. A buffer
/// split across several objects is not describable here.
///
/// The descriptor owns the file descriptor and keeps it open for the life of the
/// surface built from it. libva does not take ownership (the driver resolves the
/// buffer during `vaCreateSurfaces` and leaves the fd alone), so holding it
/// costs one descriptor and removes the question of whether closing it early is
/// safe.
#[derive(Debug)]
pub struct DmaBuf {
	/// Pixel format, a `DRM_FORMAT_*` code from `drm_fourcc.h`.
	pub drm_format: u32,
	/// Format modifier describing the tiling of the object.
	pub modifier: u64,
	/// Width of the picture in pixels.
	///
	/// The visible width, not the allocated one: the padding lives in each
	/// plane's pitch and offset.
	pub width: u32,
	/// Height of the picture in pixels, likewise the visible height.
	pub height: u32,
	/// Plane offsets and pitches, in format order. One to four.
	pub planes: Vec<Plane>,
	/// The exported descriptor, held open until the surface is destroyed.
	pub fd: OwnedFd,
	/// The YUV color space of the pixels, where the producer knows it.
	///
	/// Ignored for packed RGB. The encoder converts a YUV buffer whose space
	/// differs from the stream's. Untagged 8-bit YUV uses the stream's space.
	/// P010 requires an explicit SDR color, since it could carry HDR.
	pub color: Option<Color>,
}

impl DmaBuf {
	/// Describes a surface exported by [`Surface::export_prime`] for import elsewhere.
	///
	/// The color is left unknown; set [`color`](Self::color) when the
	/// producer knows it. The descriptor carries the coded surface dimensions.
	/// Use [`Self::from_prime_cropped`] when the visible dimensions are smaller.
	///
	/// # Errors
	///
	/// Fails unless the export is one object holding one composed layer, which
	/// is what `export_prime` asks the driver for.
	pub(crate) fn from_prime(mut exported: DrmPrimeSurfaceDescriptor) -> Result<Self, Error> {
		if exported.objects.len() != 1 || exported.layers.len() != 1 {
			return Err(Error::Layout {
				objects: exported.objects.len(),
				layers: exported.layers.len(),
			});
		}
		let object = exported.objects.remove(0);
		let layer = &exported.layers[0];
		validate_dimensions(layer.drm_format, exported.width, exported.height)?;
		Ok(Self {
			drm_format: layer.drm_format,
			modifier: object.drm_format_modifier,
			width: exported.width,
			height: exported.height,
			planes: layer
				.planes()
				.map(|plane| Plane {
					offset: plane.offset,
					pitch: plane.pitch,
				})
				.collect(),
			fd: object.fd,
			color: None,
		})
	}

	/// Sets the visible size to the top-left `width` by `height` pixels, keeping the
	/// exported plane offsets and pitches so import skips the coded padding.
	/// As with [`Self::from_prime`], the color is left unknown.
	///
	/// # Errors
	///
	/// Fails for an empty crop, a crop extending past the export or any error
	/// from [`Self::from_prime`].
	pub(crate) fn from_prime_cropped(
		exported: DrmPrimeSurfaceDescriptor,
		width: u32,
		height: u32,
	) -> Result<Self, Error> {
		if width == 0 || height == 0 || width > exported.width || height > exported.height {
			return Err(Error::Crop {
				visible: (width, height),
				coded: (exported.width, exported.height),
			});
		}
		let mut buffer = Self::from_prime(exported)?;
		validate_dimensions(buffer.drm_format, width, height)?;
		buffer.width = width;
		buffer.height = height;
		Ok(buffer)
	}

	/// The pixel layout, or an unsupported DRM code.
	pub fn format(&self) -> Result<Format, Error> {
		Format::try_from(self.drm_format)
	}

	fn validate(&self) -> Result<Format, Error> {
		let format = self.format()?;
		if !(1..=4).contains(&self.planes.len()) {
			return Err(Error::Planes(self.planes.len()));
		}
		validate_dimensions(self.drm_format, self.width, self.height)?;
		Ok(format)
	}

	pub(crate) fn import(
		self,
		display: &Display,
		usage_hint: Option<UsageHint>,
	) -> Result<Surface<Option<Self>>, Error> {
		let format = self.validate()?;
		Ok(display.create_surface(
			format.target(),
			Some(format.fourcc()),
			self.width,
			self.height,
			usage_hint,
			Some(self),
		)?)
	}

	pub(crate) fn import_owned(
		owner: Arc<Self>,
		display: &Display,
		usage_hint: Option<UsageHint>,
	) -> Result<Surface<Arc<Self>>, Error> {
		let format = owner.validate()?;
		Ok(display.create_surface(
			format.target(),
			Some(format.fourcc()),
			owner.width,
			owner.height,
			usage_hint,
			owner,
		)?)
	}
}

/// Validates dimensions whose chroma is sampled once for every two luma pixels and rows.
pub(crate) fn validate_dimensions(drm_format: u32, width: u32, height: u32) -> Result<(), Error> {
	if width == 0
		|| height == 0
		|| (matches!(drm_format, drm::NV12 | drm::P010 | drm::YUV420 | drm::YVU420)
			&& (!width.is_multiple_of(2) || !height.is_multiple_of(2)))
	{
		return Err(Error::Dimensions {
			drm_format,
			width,
			height,
		});
	}
	Ok(())
}

impl DmaBuf {
	/// The DRM PRIME 2 descriptor `vaCreateSurfaces` imports this buffer through.
	fn descriptor(&self) -> VADRMPRIMESurfaceDescriptor {
		// `import` has checked the format and the plane count; an unmapped format
		// reaching here anyway goes out as zero, which the driver refuses.
		let mut descriptor = VADRMPRIMESurfaceDescriptor {
			fourcc: self.format().map_or(0, Format::fourcc),
			width: self.width,
			height: self.height,
			num_objects: 1,
			num_layers: 1,
			..Default::default()
		};

		descriptor.objects[0].fd = self.fd.as_raw_fd();
		descriptor.objects[0].size = buffer_size(&self.fd);
		descriptor.objects[0].drm_format_modifier = self.modifier;

		let layer = &mut descriptor.layers[0];
		layer.drm_format = self.drm_format;
		layer.num_planes = self.planes.len().min(4) as u32;
		for (index, plane) in self.planes.iter().take(4).enumerate() {
			layer.object_index[index] = 0;
			layer.offset[index] = plane.offset;
			layer.pitch[index] = plane.pitch;
		}

		descriptor
	}

	fn create_import<R>(
		&self,
		mut attrs: Vec<bindings::VASurfaceAttrib>,
		create: impl FnOnce(&mut [bindings::VASurfaceAttrib]) -> R,
	) -> R {
		// Neither moved nor touched until `create` returns, so the pointer the attribute takes
		// from it last borrows it. The fd it names stays open in `self`, which the surface owns.
		let mut descriptor = self.descriptor();
		attrs.push(bindings::VASurfaceAttrib::new_drm_prime_2_memory_type());
		attrs.push(bindings::VASurfaceAttrib::new_drm_prime_2_descriptor(&mut descriptor));
		create(&mut attrs)
	}
}

impl SurfaceMemoryDescriptor for Option<DmaBuf> {
	fn create_with<R>(
		&mut self,
		attrs: Vec<bindings::VASurfaceAttrib>,
		create: impl FnOnce(&mut [bindings::VASurfaceAttrib]) -> R,
	) -> R {
		match self {
			Some(buffer) => buffer.create_import(attrs, create),
			None => ().create_with(attrs, create),
		}
	}
}

impl SurfaceMemoryDescriptor for Arc<DmaBuf> {
	fn create_with<R>(
		&mut self,
		attrs: Vec<bindings::VASurfaceAttrib>,
		create: impl FnOnce(&mut [bindings::VASurfaceAttrib]) -> R,
	) -> R {
		self.create_import(attrs, create)
	}
}

/// Returns the size of the DMA-BUF behind `fd`, or zero when the kernel will not say.
///
/// A DMA-BUF reports its size through `lseek(SEEK_END)`. Intel's iHD driver
/// refuses to import packed RGB with a size of zero, where for YUV formats it
/// works the size out from the layout; zero stays the fallback because it is
/// what the other drivers expect when the size is unknown. The seek moves the
/// file offset shared with the producer's descriptor. The kernel accepts only
/// the start and the end as a DMA-BUF offset (not even `SEEK_CUR`), so the
/// offset was at the start before, and seeking back there restores it.
fn buffer_size(fd: &OwnedFd) -> u32 {
	let Ok(clone) = fd.try_clone() else {
		return 0;
	};
	let mut file = std::fs::File::from(clone);
	let size = file
		.seek(SeekFrom::End(0))
		.ok()
		.and_then(|size| u32::try_from(size).ok());
	let _ = file.seek(SeekFrom::Start(0));
	size.unwrap_or(0)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn every_mapped_format_has_a_render_target() {
		for format in [
			drm::NV12,
			drm::P010,
			drm::YUV420,
			drm::YVU420,
			drm::YUYV,
			drm::XRGB8888,
			drm::ARGB8888,
			drm::XBGR8888,
			drm::ABGR8888,
			drm::BGRX8888,
			drm::BGRA8888,
		] {
			let mapped = Format::try_from(format).expect("mapped");
			assert_eq!(mapped.drm_format(), format);
			assert_ne!(mapped.target(), 0);
		}
	}

	#[test]
	fn packed_rgb_maps_to_the_byte_order_name() {
		// DRM XRGB8888 is a little-endian word, so memory holds B G R X, which
		// VA-API calls BGRX.
		assert_eq!(Format::try_from(drm::XRGB8888).unwrap().fourcc(), VA_FOURCC_BGRX);
		assert_eq!(Format::try_from(drm::ABGR8888).unwrap().fourcc(), VA_FOURCC_RGBA);
		assert_eq!(Format::try_from(drm::YUV420).unwrap().fourcc(), VA_FOURCC_I420);
		assert!(matches!(
			Format::try_from(u32::from_le_bytes(*b"ZZZZ")),
			Err(Error::Unsupported(_))
		));
	}

	#[test]
	fn four_two_zero_dimensions_are_nonzero_and_even() {
		for format in [drm::NV12, drm::P010, drm::YUV420, drm::YVU420] {
			for size in [(0, 2), (2, 0), (1, 2), (2, 1), (3, 3)] {
				assert!(
					validate_dimensions(format, size.0, size.1).is_err(),
					"{format:#x} {size:?}"
				);
			}
			assert!(validate_dimensions(format, 2, 2).is_ok());
		}
		assert!(validate_dimensions(drm::YUYV, 1, 3).is_ok());
		assert!(validate_dimensions(drm::XRGB8888, 1, 1).is_ok());
	}
}
