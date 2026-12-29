// Copyright 2022 The ChromiumOS Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

use std::marker::PhantomData;
use std::sync::atomic::AtomicBool;

use crate::bindings;
use crate::ffi_int;
use crate::surface::sync_checked;
use crate::va_check;
use crate::Display;
use crate::Surface;
use crate::SurfaceMemoryDescriptor;
use crate::VaError;

/// Checks the bounds of a strided image plane without touching its bytes.
///
/// The last row only needs `width` bytes, so a valid plane may end before the
/// end of its final pitch. Callers retain their own directional copy loops.
pub(crate) fn validate_strided_plane(
	len: usize,
	offset: usize,
	pitch: usize,
	width: usize,
	rows: usize,
) -> Result<(), VaError> {
	if rows == 0 {
		return Ok(());
	}
	let end = (rows - 1)
		.checked_mul(pitch)
		.and_then(|start| start.checked_add(offset)?.checked_add(width));
	if pitch < width || end.is_none_or(|end| end > len) {
		return Err(VaError::status(bindings::VA_STATUS_ERROR_INVALID_IMAGE));
	}
	Ok(())
}

/// Copies `rows` rows of `width` bytes from tightly packed `src` into the image
/// plane at `offset` with `pitch` bytes per row, failing when the plane does
/// not hold them.
pub(crate) fn fill_plane(
	dst: &mut [u8],
	offset: usize,
	pitch: usize,
	src: &[u8],
	width: usize,
	rows: usize,
) -> Result<(), VaError> {
	if width == 0 {
		return Ok(());
	}
	crate::image::validate_strided_plane(dst.len(), offset, pitch, width, rows)?;
	for (row, src) in src.chunks_exact(width).take(rows).enumerate() {
		let start = offset + row * pitch;
		dst[start..start + width].copy_from_slice(src);
	}
	Ok(())
}

/// A `VAImage` libva created, destroyed on drop.
pub(crate) struct Created {
	display: Display,
	image: bindings::VAImage,
}

impl Drop for Created {
	fn drop(&mut self) {
		// Safe since `self.image` is a valid `VAImage` of `self.display`.
		unsafe {
			self.display
				.api()
				.vaDestroyImage(self.display.handle(), self.image.image_id);
		}
	}
}

/// A [`Created`] image whose buffer is mapped into our address space, unmapped
/// on drop before the image is destroyed.
struct Mapping {
	created: Option<Created>,
	data: *mut u8,
	/// Cleared once the buffer is unmapped, so drop never unmaps it twice.
	mapped: bool,
}

// Safe since `data` is plain client memory owned by the mapping, and the libva calls
// that release it go through `Display`, which is thread-safe. `Image` reads it only
// through `&self` and `ImageMut` writes it only through `&mut self`, so the borrow
// rules still exclude a data race.
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}

impl Mapping {
	/// Maps `created`'s buffer, destroying the image if that fails.
	fn new(created: Created, display_resolution: (u32, u32)) -> Result<Self, VaError> {
		let mut addr = std::ptr::null_mut();
		// Safe since `created.image` is a valid `VAImage` of `created.display`.
		va_check(unsafe {
			created
				.display
				.api()
				.vaMapBuffer(created.display.handle(), created.image.buf, &mut addr)
		})?;
		let mapping = Self {
			created: Some(created),
			data: addr.cast(),
			mapped: true,
		};

		// The guard unmaps and destroys the image when the driver hands back a
		// mapping we cannot use.
		let image = mapping.image();
		if mapping.data.is_null()
			|| u32::from(image.width) < display_resolution.0
			|| u32::from(image.height) < display_resolution.1
			|| isize::try_from(image.data_size).is_err()
		{
			return Err(VaError::status(bindings::VA_STATUS_ERROR_INVALID_IMAGE));
		}
		Ok(mapping)
	}

	fn image(&self) -> &bindings::VAImage {
		&self.created().image
	}

	fn len(&self) -> usize {
		self.image().data_size as usize
	}

	fn created(&self) -> &Created {
		self.created.as_ref().expect("a mapping owns its image until recycled")
	}

	fn recycle(&mut self) -> Result<Created, VaError> {
		self.unmap()?;
		Ok(self.created.take().expect("unmapped above"))
	}

	/// Unmaps the buffer, leaving the image to be destroyed on drop.
	fn unmap(&mut self) -> Result<(), VaError> {
		self.mapped = false;
		// Safe since the buffer was mapped in `new` and not unmapped since.
		va_check(unsafe {
			self.created()
				.display
				.api()
				.vaUnmapBuffer(self.created().display.handle(), self.image().buf)
		})
	}
}

impl Drop for Mapping {
	fn drop(&mut self) {
		if self.mapped {
			// Nothing to report a failure to; the image is destroyed regardless.
			let _ = self.unmap();
		}
	}
}

/// Creates a `VAImage` in `format` at `coded_resolution`.
fn create(
	display: &Display,
	mut format: bindings::VAImageFormat,
	coded_resolution: (u32, u32),
) -> Result<Created, VaError> {
	// An all-zero byte-pattern is a valid initial value for `VAImage`.
	let mut image: bindings::VAImage = Default::default();
	// Safe because `display` is a valid display handle.
	va_check(unsafe {
		display.api().vaCreateImage(
			display.handle(),
			&mut format,
			ffi_int(coded_resolution.0)?,
			ffi_int(coded_resolution.1)?,
			&mut image,
		)
	})?;
	Ok(Created {
		display: display.clone(),
		image,
	})
}

/// A read-only view of a surface's pixels in client memory, borrowing the surface.
///
/// For writing pixels into a surface, see [`ImageMut`].
pub(crate) struct Image<'a> {
	mapping: Mapping,
	/// Keeps the surface from being dropped or written through an [`ImageMut`] while we exist.
	surface: PhantomData<&'a ()>,
}

impl<'a> Image<'a> {
	fn new(created: Created, display_resolution: (u32, u32)) -> Result<Self, VaError> {
		Ok(Image {
			mapping: Mapping::new(created, display_resolution)?,
			surface: PhantomData,
		})
	}

	/// Create a new derived image from this `surface` using `vaDeriveImage`.
	///
	/// Derived images are a direct view (i.e. without any copy) on the buffer content of
	/// `surface`. On the other hand, not all `Surface`s can be derived.
	///
	/// `visible_rect` is the visible rectangle inside `surface` that we want to access.
	///
	/// # Safety
	///
	/// Nothing may write `surface`, through VA-API or otherwise, while the image
	/// lives, nor still be writing it, such as a synced decoded picture the pool
	/// hands out again only once every reference to it has dropped.
	pub(crate) unsafe fn derive_from<D: SurfaceMemoryDescriptor>(
		surface: &'a Surface<D>,
		visible_rect: (u32, u32),
	) -> Result<Self, VaError> {
		// An all-zero byte-pattern is a valid initial value for `VAImage`.
		let mut image: bindings::VAImage = Default::default();

		// Safe because `surface` has a valid display handle and ID.
		va_check(unsafe {
			surface
				.display()
				.api()
				.vaDeriveImage(surface.display().handle(), surface.id(), &mut image)
		})?;
		let created = Created {
			display: surface.display().clone(),
			image,
		};

		Self::new(created, visible_rect)
	}

	/// Create new image from `surface` using `vaCreateImage` and `vaGetImage`.
	///
	/// `visible_rect` is the visible rectangle inside `surface` that we want to access.
	///
	/// The image will contain a copy of `surface`'s data' in the desired `format` and
	/// `coded_resolution`, meaning the data can be scaled if `coded_resolution` and `visible_rect`
	/// differ.
	pub(crate) fn create_from<D: SurfaceMemoryDescriptor>(
		surface: &'a Surface<D>,
		format: bindings::VAImageFormat,
		coded_resolution: (u32, u32),
		visible_rect: (u32, u32),
	) -> Result<Image<'a>, VaError> {
		Self::get(
			surface,
			create(surface.display(), format, coded_resolution)?,
			coded_resolution,
			visible_rect,
		)
	}

	pub(crate) fn get<D: SurfaceMemoryDescriptor>(
		surface: &'a Surface<D>,
		created: Created,
		coded_resolution: (u32, u32),
		visible_rect: (u32, u32),
	) -> Result<Self, VaError> {
		// Safe because the display handle is valid, `surface` is a valid VASurface and
		// `created.image` is a valid `VAImage`.
		va_check(unsafe {
			surface.display().api().vaGetImage(
				surface.display().handle(),
				surface.id(),
				0,
				0,
				coded_resolution.0,
				coded_resolution.1,
				created.image.image_id,
			)
		})?;

		Self::new(created, visible_rect)
	}

	/// Returns the unmapped staging image for reuse on this sequence.
	pub(crate) fn recycle(mut self) -> Result<Created, VaError> {
		self.mapping.recycle()
	}

	/// Get a reference to the underlying `VAImage` that describes this image.
	pub(crate) fn image(&self) -> &bindings::VAImage {
		self.mapping.image()
	}
}

impl AsRef<[u8]> for Image<'_> {
	fn as_ref(&self) -> &[u8] {
		// Safe since the buffer stays mapped for `data_size` bytes while `self` lives, and
		// nothing writes it: a created image is our own copy, and a derived one excludes
		// every writer of the surface (see `derive_from`).
		unsafe { std::slice::from_raw_parts(self.mapping.data, self.mapping.len()) }
	}
}

/// Pixels to write into a surface, borrowing it mutably until [`put`](Self::put)
/// copies them in.
///
/// Dropped without `put`, the image is discarded and the surface left as it was.
///
#[must_use = "an image is written into its surface only by `put`"]
pub(crate) struct ImageMut<'a> {
	mapping: Mapping,
	surface_id: bindings::VASurfaceID,
	/// The surface's size, which the driver may have enlarged the image past.
	size: (u32, u32),
	/// Retires the surface, which this borrows mutably, when `put` cannot tell whether it is idle.
	retired: &'a AtomicBool,
}

impl<'a> ImageMut<'a> {
	/// Creates an image in `format` at `surface`'s size without reading the
	/// surface back first, so every byte starts unspecified.
	///
	/// Write every pixel [`put`](Self::put) should not leave unspecified: it
	/// copies the image's top-left area, the surface's size, into the surface.
	pub fn create_uninitialized<D: SurfaceMemoryDescriptor>(
		surface: &'a mut Surface<D>,
		format: bindings::VAImageFormat,
	) -> Result<Self, VaError> {
		Self::staged(surface, format, None)
	}

	/// The slot retains the image between uploads to this same surface.
	pub(crate) fn staged<D: SurfaceMemoryDescriptor>(
		surface: &'a mut Surface<D>,
		format: bindings::VAImageFormat,
		staging: Option<Created>,
	) -> Result<Self, VaError> {
		if surface.is_retired() {
			return Err(VaError::status(bindings::VA_STATUS_ERROR_OPERATION_FAILED));
		}
		let size = surface.size();
		let created = match staging {
			Some(image) => image,
			None => create(surface.display(), format, size)?,
		};
		Ok(Self {
			mapping: Mapping::new(created, size)?,
			surface_id: surface.id(),
			size,
			retired: surface.retired(),
		})
	}

	/// Get a reference to the underlying `VAImage` that describes this image.
	pub fn image(&self) -> &bindings::VAImage {
		self.mapping.image()
	}

	/// Copies the image into its surface with `vaPutImage`, returning once the
	/// surface holds it.
	pub fn put(self) -> Result<(), VaError> {
		let (surface_id, retired) = (self.surface_id, self.retired);
		let image = self.submit()?;
		// The public borrow ends here, so complete the copy before releasing either resource.
		sync_checked(&image.display, surface_id, retired).map_err(|error| {
			if error.ambiguous {
				// The driver may still read the image. Leaking it keeps its display open too.
				std::mem::forget(image);
			}
			error.error
		})
	}

	/// Queues the copy. The slot must keep the image and surface until the encode syncs.
	pub(crate) fn submit(mut self) -> Result<Created, VaError> {
		let created = self.mapping.recycle()?;
		let display = &created.display;
		let (width, height) = self.size;
		// Safe because the display handle is valid, `self.surface_id` is a surface we
		// borrow, and the image is a valid, unmapped `VAImage` at least this large.
		va_check(unsafe {
			display.api().vaPutImage(
				display.handle(),
				self.surface_id,
				created.image.image_id,
				0,
				0,
				width,
				height,
				0,
				0,
				width,
				height,
			)
		})?;
		Ok(created)
	}
}

// The mapping that unmaps and destroys the image carries no lifetime, so these empty
// drops are what make the drop checker hold the surface borrowed until it has run: libva
// destroys an image only while its surface lives.
impl Drop for Image<'_> {
	fn drop(&mut self) {}
}

impl Drop for ImageMut<'_> {
	fn drop(&mut self) {}
}

impl AsMut<[u8]> for ImageMut<'_> {
	fn as_mut(&mut self) -> &mut [u8] {
		// Safe since the buffer stays mapped for `data_size` bytes while `self` lives, and
		// `&mut self` makes this the only reference to it.
		unsafe { std::slice::from_raw_parts_mut(self.mapping.data, self.mapping.len()) }
	}
}

#[cfg(test)]
mod test;
