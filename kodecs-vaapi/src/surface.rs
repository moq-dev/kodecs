// Copyright 2022 The ChromiumOS Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

use std::os::fd::FromRawFd;
use std::os::fd::OwnedFd;
use std::os::raw::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::bindings;
use crate::display::Display;
use crate::ffi_int;
use crate::va_check;
use crate::UsageHint;
use crate::VASurfaceID;
use crate::VaError;

/// Trait describing a memory backing for surfaces.
///
/// Using external memory for backing a VA surface is done in two steps:
///
/// 1. Build the descriptor specific to the memory type we want to use,
/// 2. Mention this descriptor as an attribute to be passed to `vaCreateSurfaces`.
pub(crate) trait SurfaceMemoryDescriptor {
	/// Calls `create` with `attrs` and the attributes that attach this memory to the surface.
	///
	/// Whatever those attributes point at lives, unmoved, until `create` returns.
	fn create_with<R>(
		&mut self,
		attrs: Vec<bindings::VASurfaceAttrib>,
		create: impl FnOnce(&mut [bindings::VASurfaceAttrib]) -> R,
	) -> R;
}

/// Used when we want the VA driver to allocate surface memory for us. In this case we don't need
/// to add any specific attribute for surface creation.
impl SurfaceMemoryDescriptor for () {
	fn create_with<R>(
		&mut self,
		mut attrs: Vec<bindings::VASurfaceAttrib>,
		create: impl FnOnce(&mut [bindings::VASurfaceAttrib]) -> R,
	) -> R {
		create(&mut attrs)
	}
}

/// An owned VA surface that is tied to a particular `Display`.
pub(crate) struct Surface<D: SurfaceMemoryDescriptor> {
	display: Display,
	id: bindings::VASurfaceID,
	descriptor: Option<D>,
	/// Set when the driver may still access this surface after a failed sync.
	/// A retired surface is never returned to a pool or destroyed by this wrapper.
	retired: AtomicBool,
	pub(crate) rt_format: u32,
	width: u32,
	height: u32,
}

impl From<i32> for bindings::VAGenericValue {
	fn from(i: i32) -> Self {
		Self {
			type_: bindings::VAGenericValueType::VAGenericValueTypeInteger,
			value: bindings::_VAGenericValue__bindgen_ty_1 { i },
		}
	}
}

impl From<f32> for bindings::VAGenericValue {
	fn from(f: f32) -> Self {
		Self {
			type_: bindings::VAGenericValueType::VAGenericValueTypeFloat,
			value: bindings::_VAGenericValue__bindgen_ty_1 { f },
		}
	}
}

impl From<*mut c_void> for bindings::VAGenericValue {
	fn from(p: *mut c_void) -> Self {
		Self {
			type_: bindings::VAGenericValueType::VAGenericValueTypePointer,
			value: bindings::_VAGenericValue__bindgen_ty_1 { p },
		}
	}
}

/// Helpers to build valid `VASurfaceAttrib`s.
impl bindings::VASurfaceAttrib {
	pub fn new_pixel_format(fourcc: u32) -> Self {
		Self {
			type_: bindings::VASurfaceAttribType::VASurfaceAttribPixelFormat,
			flags: bindings::VA_SURFACE_ATTRIB_SETTABLE,
			value: bindings::VAGenericValue::from(fourcc as i32),
		}
	}

	pub fn new_usage_hint(usage_hint: UsageHint) -> Self {
		Self {
			type_: bindings::VASurfaceAttribType::VASurfaceAttribUsageHint,
			flags: bindings::VA_SURFACE_ATTRIB_SETTABLE,
			value: bindings::VAGenericValue::from(usage_hint.bits() as i32),
		}
	}

	/// Marks the surface as importing DRM PRIME 2 memory, the only external memory the crate takes.
	pub fn new_drm_prime_2_memory_type() -> Self {
		Self {
			type_: bindings::VASurfaceAttribType::VASurfaceAttribMemoryType,
			flags: bindings::VA_SURFACE_ATTRIB_SETTABLE,
			value: bindings::VAGenericValue::from(bindings::VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2 as i32),
		}
	}

	/// Points the driver at `desc`, which must stay in place until `vaCreateSurfaces` returns.
	pub fn new_drm_prime_2_descriptor(desc: &mut bindings::VADRMPRIMESurfaceDescriptor) -> Self {
		Self {
			type_: bindings::VASurfaceAttribType::VASurfaceAttribExternalBufferDescriptor,
			flags: bindings::VA_SURFACE_ATTRIB_SETTABLE,
			value: bindings::VAGenericValue::from(desc as *mut _ as *mut c_void),
		}
	}
}

impl<D: SurfaceMemoryDescriptor> Surface<D> {
	/// Allocate a surface backed by one descriptor.
	pub(crate) fn new(
		display: Display,
		rt_format: u32,
		va_fourcc: Option<u32>,
		width: u32,
		height: u32,
		usage_hint: Option<UsageHint>,
		mut descriptor: D,
	) -> Result<Self, VaError> {
		let mut attrs = vec![];

		if let Some(usage_hint) = usage_hint {
			attrs.push(bindings::VASurfaceAttrib::new_usage_hint(usage_hint));
		}

		if let Some(fourcc) = va_fourcc {
			attrs.push(bindings::VASurfaceAttrib::new_pixel_format(fourcc));
		}

		let mut surface_id: VASurfaceID = 0;
		descriptor.create_with(attrs, |attrs| {
			// Safe because `display` is a valid VADisplay, `surface_id` holds the one surface
			// asked for, `attrs` is passed with its length, and what its pointers name lives
			// until `create_with` returns.
			va_check(unsafe {
				display.api().vaCreateSurfaces(
					display.handle(),
					rt_format,
					width,
					height,
					&mut surface_id,
					1,
					attrs.as_mut_ptr(),
					ffi_int(attrs.len())?,
				)
			})
		})?;
		Ok(Self {
			display,
			id: surface_id,
			descriptor: Some(descriptor),
			retired: AtomicBool::new(false),
			rt_format,
			width,
			height,
		})
	}

	/// The display that created this surface.
	pub fn display(&self) -> &Display {
		&self.display
	}

	/// Wrapper around `vaSyncSurface` that blocks until all pending operations on the render
	/// target have been completed.
	///
	/// Upon return it
	/// is safe to use the render target for a different picture.
	#[cfg(test)]
	pub fn sync(&self) -> Result<(), VaError> {
		// Safe because `self` represents a valid VASurface.
		va_check(unsafe { self.display.api().vaSyncSurface(self.display.handle(), self.id) })
	}

	/// Marks this surface as unsafe to reuse after an ambiguous driver failure.
	pub(crate) fn retire(&self) {
		self.retired.store(true, Ordering::Release);
	}

	pub(crate) fn is_retired(&self) -> bool {
		self.retired.load(Ordering::Acquire)
	}

	/// Waits for a surface and classifies a failed wait using the driver's status query.
	pub(crate) fn sync_checked(&self) -> Result<(), SyncError> {
		sync_checked(&self.display, self.id, &self.retired)
	}

	pub(crate) fn ready(&self) -> Result<bool, VaError> {
		ready(&self.display, self.id)
	}

	/// The flag [`retire`](Self::retire) sets, for [`sync_checked`] by a borrower that cannot
	/// name `D`.
	pub(crate) fn retired(&self) -> &AtomicBool {
		&self.retired
	}

	/// Convenience function to return a VASurfaceID vector. Useful to interface with the C API
	/// where a surface array might be needed.
	pub(crate) fn as_id_vec(surfaces: &[Self]) -> Vec<bindings::VASurfaceID> {
		surfaces.iter().map(|surface| surface.id).collect()
	}

	/// Returns the ID of this surface.
	pub(crate) fn id(&self) -> bindings::VASurfaceID {
		self.id
	}

	/// Returns the dimensions of this surface.
	pub fn size(&self) -> (u32, u32) {
		(self.width, self.height)
	}

	/// Exports the surface for reading, with its planes composed into layers.
	///
	/// Call [`Self::sync_checked`] before reading the exported memory if the GPU may still be writing it.
	pub fn export_prime(&self) -> Result<DrmPrimeSurfaceDescriptor, VaError> {
		let mut desc: bindings::VADRMPRIMESurfaceDescriptor = Default::default();

		va_check(unsafe {
			self.display.api().vaExportSurfaceHandle(
				self.display.handle(),
				self.id(),
				bindings::VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2,
				bindings::VA_EXPORT_SURFACE_READ_ONLY | bindings::VA_EXPORT_SURFACE_COMPOSED_LAYERS,
				&mut desc as *mut _ as *mut c_void,
			)
		})?;

		// We do not use a `From<VADRMPRIMESurfaceDescriptor>` implementation as this would allow
		// to create "safe" descriptors outside of this method and thus from made up values,
		// violating the safety guarantee that our FDs are legit.

		// Take ownership of every fd the driver exported before validating anything, so
		// a descriptor we refuse still closes them.
		let num_objects = desc.num_objects as usize;
		let objects: Vec<_> = desc
			.objects
			.iter()
			.take(num_objects)
			.filter(|o| o.fd >= 0)
			.map(|o| {
				DrmPrimeSurfaceDescriptorObject {
					// Safe because `o.fd` is a non-negative file descriptor `vaExportSurfaceHandle`
					// handed to us, and nothing else owns it.
					fd: unsafe { OwnedFd::from_raw_fd(o.fd) },
					size: o.size,
					drm_format_modifier: o.drm_format_modifier,
				}
			})
			.collect();

		let num_layers = desc.num_layers as usize;
		let layers_valid = desc.layers.iter().take(num_layers).all(|l| {
			let planes = l.num_planes as usize;
			planes > 0
				&& planes <= l.object_index.len()
				&& l.object_index[..planes].iter().all(|&i| (i as usize) < num_objects)
		});
		if num_objects > desc.objects.len()
			|| objects.len() != num_objects
			|| num_layers > desc.layers.len()
			|| !layers_valid
		{
			return Err(VaError::status(bindings::VA_STATUS_ERROR_OPERATION_FAILED));
		}

		let layers = (0..num_layers)
			.map(|i| desc.layers[i])
			.map(|l| crate::dmabuf::Layer {
				drm_format: l.drm_format,
				num_planes: l.num_planes as usize,
				object_index: l.object_index,
				offset: l.offset,
				pitch: l.pitch,
			})
			.collect();

		Ok(DrmPrimeSurfaceDescriptor {
			fourcc: desc.fourcc,
			width: desc.width,
			height: desc.height,
			objects,
			layers,
		})
	}
}

// No `AsMut`: the surface reads the descriptor's memory, such as a DMA-BUF's fds, for as
// long as it lives, so nothing may replace or close it before the surface drops.
impl<D: SurfaceMemoryDescriptor> AsRef<D> for Surface<D> {
	fn as_ref(&self) -> &D {
		self.descriptor.as_ref().expect("surface descriptor is retained")
	}
}

impl<D: SurfaceMemoryDescriptor> Drop for Surface<D> {
	fn drop(&mut self) {
		if self.retired.load(Ordering::Acquire) {
			// A retired surface may still be accessed by the driver. Keep both the
			// imported descriptor and the display alive until the process exits.
			if let Some(descriptor) = self.descriptor.take() {
				std::mem::forget(descriptor);
			}
			std::mem::forget(self.display.clone());
			return;
		}
		// Safe because `self` represents a valid VASurface.
		unsafe {
			self.display
				.api()
				.vaDestroySurfaces(self.display.handle(), &mut self.id, 1)
		};
	}
}

/// Waits for the live surface `id` of `display`. After a failed wait whose status query does not
/// report the surface idle, sets its `retired` flag.
pub(crate) fn sync_checked(
	display: &Display,
	id: bindings::VASurfaceID,
	retired: &AtomicBool,
) -> Result<(), SyncError> {
	// Safe because the caller passes a live surface of `display`.
	va_check(unsafe { display.api().vaSyncSurface(display.handle(), id) }).map_err(|error| {
		let ambiguous = !matches!(ready(display, id), Ok(true));
		if ambiguous {
			retired.store(true, Ordering::Release);
		}
		SyncError { error, ambiguous }
	})
}

/// Whether the live surface `id` of `display` is idle.
fn ready(display: &Display, id: bindings::VASurfaceID) -> Result<bool, VaError> {
	let mut status = 0;
	// Safe because the caller passes a live surface of `display`, and status is writable.
	va_check(unsafe { display.api().vaQuerySurfaceStatus(display.handle(), id, &mut status) })?;
	use bindings::VASurfaceStatus as Status;
	match status {
		Status::VASurfaceReady | Status::VASurfaceSkipped => Ok(true),
		Status::VASurfaceRendering | Status::VASurfaceDisplaying => Ok(false),
		_ => Err(VaError::status(bindings::VA_STATUS_ERROR_OPERATION_FAILED)),
	}
}

/// A failed `vaSyncSurface`, with whether the surface status left DMA ownership ambiguous.
#[derive(Debug)]
pub(crate) struct SyncError {
	pub(crate) error: VaError,
	pub(crate) ambiguous: bool,
}

/// One DMA-BUF backing an exported surface.
pub(crate) struct DrmPrimeSurfaceDescriptorObject {
	/// Owned handle to the buffer.
	pub fd: OwnedFd,
	/// Buffer size in bytes.
	pub size: u32,
	/// DRM modifier describing the memory layout, such as tiling or compression.
	pub drm_format_modifier: u64,
}

/// A surface exported by [`Surface::export_prime`].
pub(crate) struct DrmPrimeSurfaceDescriptor {
	/// VA fourcc for the whole surface.
	pub fourcc: u32,
	/// Surface width in pixels.
	pub width: u32,
	/// Surface height in pixels.
	pub height: u32,
	/// DMA-BUFs that own the storage for the planes.
	pub objects: Vec<DrmPrimeSurfaceDescriptorObject>,
	/// Images describing how to read the planes from [`Self::objects`].
	pub layers: Vec<crate::dmabuf::Layer>,
}

#[cfg(test)]
mod test;
