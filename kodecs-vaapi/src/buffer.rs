// Copyright 2022, 2024 The ChromiumOS Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

//! Helpers around `VABuffer`s.

use std::rc::Rc;
use tracing::error;

use crate::Context;
use crate::VaError;
use crate::bindings;
use crate::ffi_int;
use crate::va_check;

/// A libva parameter struct, tied to the one buffer type whose contents it is.
///
/// Crate-private, so the implementations below are all there are.
///
/// # Safety
///
/// `Self` is the C struct libva defines the contents of a [`KIND`](Self::KIND) buffer to be, so a
/// driver reading the buffer stays within it.
pub(crate) unsafe trait VaParam {
	/// The buffer type libva reads this struct from.
	const KIND: bindings::VABufferType::Type;
}

/// Implements [`VaParam`] for the structs `va.h` and its codec headers document for each type.
macro_rules! va_params {
	($($kind:ident: $($param:ident),+;)+) => {
		$($(
			// Safe because libva documents a `$kind` buffer as holding one `$param`.
			unsafe impl VaParam for bindings::$param {
				const KIND: bindings::VABufferType::Type = bindings::VABufferType::$kind;
			}
		)+)+
	};
}

va_params! {
	VAPictureParameterBufferType: VAPictureParameterBufferH264, VAPictureParameterBufferHEVC;
	VAIQMatrixBufferType: VAIQMatrixBufferH264, VAIQMatrixBufferHEVC;
	VASliceParameterBufferType: VASliceParameterBufferH264, VASliceParameterBufferHEVC;
	VAEncSequenceParameterBufferType: VAEncSequenceParameterBufferH264, VAEncSequenceParameterBufferHEVC,
		VAEncSequenceParameterBufferAV1;
	VAEncPictureParameterBufferType: VAEncPictureParameterBufferH264, VAEncPictureParameterBufferHEVC,
		VAEncPictureParameterBufferAV1;
	VAEncSliceParameterBufferType: VAEncSliceParameterBufferH264, VAEncSliceParameterBufferHEVC,
		VAEncTileGroupBufferAV1;
	VAEncPackedHeaderParameterBufferType: VAEncPackedHeaderParameterBuffer;
	VAProcPipelineParameterBufferType: VAProcPipelineParameterBuffer;
}

// Safe because libva documents the buffer as the type header with its payload right after, which
// `MiscEncParamBuffer::new` checks, and `VaMiscParam` ties the payload to the type in the header.
unsafe impl<T: VaMiscParam> VaParam for MiscEncParamBuffer<T> {
	const KIND: bindings::VABufferType::Type = bindings::VABufferType::VAEncMiscParameterBufferType;
}

/// The payload of a `VAEncMiscParameterBuffer`, tied to the one type that names it.
///
/// # Safety
///
/// `Self` is the C struct libva defines the payload of [`TYPE`](Self::TYPE) to be.
pub(crate) unsafe trait VaMiscParam {
	/// The type the buffer's header carries for this payload.
	const TYPE: bindings::VAEncMiscParameterType::Type;
}

// Safe because `va.h` documents each struct as the payload of the type named after it.
unsafe impl VaMiscParam for bindings::VAEncMiscParameterRateControl {
	const TYPE: bindings::VAEncMiscParameterType::Type =
		bindings::VAEncMiscParameterType::VAEncMiscParameterTypeRateControl;
}
unsafe impl VaMiscParam for bindings::VAEncMiscParameterHRD {
	const TYPE: bindings::VAEncMiscParameterType::Type = bindings::VAEncMiscParameterType::VAEncMiscParameterTypeHRD;
}
unsafe impl VaMiscParam for bindings::VAEncMiscParameterFrameRate {
	const TYPE: bindings::VAEncMiscParameterType::Type =
		bindings::VAEncMiscParameterType::VAEncMiscParameterTypeFrameRate;
}

// The caller supplies a typed parameter, borrowed bytes or a null output
// pointer. The returned id must be destroyed on this same display.
fn create(
	context: &Context,
	kind: bindings::VABufferType::Type,
	ptr: *mut std::ffi::c_void,
	size: usize,
) -> Result<bindings::VABufferID, VaError> {
	let mut id = 0;
	let display = context.display();
	// Safe because libva copies the one element synchronously. Output
	// storage is requested with a null pointer and belongs to the driver.
	va_check(unsafe {
		display
			.api()
			.vaCreateBuffer(display.handle(), context.id(), kind, ffi_int(size)?, 1, ptr, &mut id)
	})?;
	Ok(id)
}

fn destroy(context: &Context, id: bindings::VABufferID) {
	let display = context.display();
	// Safe because only the owner of the id calls this, once, from Drop.
	if let Err(e) = va_check(unsafe { display.api().vaDestroyBuffer(display.handle(), id) }) {
		error!("vaDestroyBuffer failed: {e}");
	}
}

/// All parameter buffers of one picture have the same context and lifetime.
/// The owning array is also the argument to vaRenderPicture.
pub(crate) struct Buffers {
	pub(crate) context: Rc<Context>,
	ids: Vec<bindings::VABufferID>,
}

impl Buffers {
	pub(crate) fn new(context: Rc<Context>) -> Self {
		Self {
			context,
			ids: Vec::new(),
		}
	}
	pub(crate) fn reserve(&mut self, count: usize) -> Result<(), std::collections::TryReserveError> {
		self.ids.try_reserve_exact(count)
	}
	pub(crate) fn ids(&mut self) -> &mut [bindings::VABufferID] {
		&mut self.ids
	}
	fn add(
		&mut self,
		kind: bindings::VABufferType::Type,
		ptr: *mut std::ffi::c_void,
		size: usize,
	) -> Result<(), VaError> {
		self.ids
			.try_reserve(1)
			.map_err(|_| VaError::status(bindings::VA_STATUS_ERROR_OPERATION_FAILED))?;
		let id = create(&self.context, kind, ptr, size)?;
		self.ids.push(id);
		Ok(())
	}
	pub(crate) fn param<T: VaParam>(&mut self, data: &T) -> Result<(), VaError> {
		self.add(
			T::KIND,
			std::ptr::from_ref(data).cast_mut().cast(),
			std::mem::size_of::<T>(),
		)
	}
	pub(crate) fn bytes(&mut self, kind: bindings::VABufferType::Type, data: &[u8]) -> Result<(), VaError> {
		let ptr = if data.is_empty() {
			std::ptr::null_mut()
		} else {
			data.as_ptr().cast_mut().cast()
		};
		self.add(kind, ptr, data.len())
	}
}

impl Drop for Buffers {
	fn drop(&mut self) {
		for &id in &self.ids {
			destroy(&self.context, id);
		}
	}
}

/// The stack layout used by `VAEncMiscParameterBuffer` submissions.
#[repr(C)]
pub(crate) struct MiscEncParamBuffer<T> {
	hdr: bindings::VAEncMiscParameterBuffer,
	pub(crate) value: T,
}

impl<T: VaMiscParam> MiscEncParamBuffer<T> {
	pub(crate) fn new(value: T) -> Self {
		// The driver finds the payload at the header's flexible array, so no padding may precede it.
		const { assert!(std::mem::offset_of!(Self, value) == std::mem::size_of::<bindings::VAEncMiscParameterBuffer>()) }
		Self {
			hdr: bindings::VAEncMiscParameterBuffer {
				type_: T::TYPE,
				data: Default::default(),
			},
			value,
		}
	}
}

/// Wrapper type representing a buffer created with `VAEncCodedBufferType`.
pub struct EncCodedBuffer {
	context: Rc<Context>,
	id: bindings::VABufferID,
	size: usize,
}

impl EncCodedBuffer {
	pub(crate) fn new(context: Rc<Context>, size: usize) -> Result<Self, VaError> {
		let id = create(
			&context,
			bindings::VABufferType::VAEncCodedBufferType,
			std::ptr::null_mut(),
			size,
		)?;
		Ok(Self { context, id, size })
	}
	pub fn id(&self) -> bindings::VABufferID {
		self.id
	}
}

impl Drop for EncCodedBuffer {
	fn drop(&mut self) {
		destroy(&self.context, self.id);
	}
}

/// One segment of a mapped coded buffer, borrowed from its [`MappedCodedBuffer`].
pub struct MappedCodedSegment<'s> {
	pub status: u32,
	pub buf: &'s [u8],
}

/// A `VAEncCodedBufferType` buffer mapped into our address space, unmapped on drop.
///
/// Borrows its buffer exclusively, so the buffer cannot be mapped twice at once, and lends
/// segments only for as long as it is borrowed itself, so none outlives the unmap.
pub struct MappedCodedBuffer<'p> {
	/// A checked immutable chain, valid until vaUnmapBuffer.
	head: *const bindings::VACodedBufferSegment,
	buffer: &'p mut EncCodedBuffer,
}

impl<'p> MappedCodedBuffer<'p> {
	/// Map a 'VAEncCodedBufferType' buffer.
	pub fn new(buffer: &'p mut EncCodedBuffer) -> Result<Self, VaError> {
		let mut addr = std::ptr::null_mut();
		let display = buffer.context.display();
		// Safe because `buffer` is a valid coded buffer of `display`, and the exclusive borrow
		// means no other mapping of it is live.
		va_check(unsafe { display.api().vaMapBuffer(display.handle(), buffer.id(), &mut addr) })?;
		// From here on, drop unmaps the buffer, an early return included.
		let mapped = Self {
			head: addr.cast(),
			buffer,
		};
		let invalid = || VaError::status(bindings::VA_STATUS_ERROR_INVALID_BUFFER);
		// Validate before lending any bytes. The driver's chain can contain
		// empty segments, so a byte budget alone cannot rule out cycles.
		let mut remaining = mapped.buffer.size;
		{
			let mut slow = mapped.chain();
			for (index, segment) in mapped.chain().enumerate() {
				let size = segment.size as usize;
				if size > remaining || size > isize::MAX as usize || (size != 0 && segment.buf.is_null()) {
					return Err(invalid());
				}
				remaining -= size;
				if index % 2 == 1 && slow.next().is_some_and(|other| std::ptr::eq(other, segment)) {
					return Err(invalid());
				}
			}
		}
		Ok(mapped)
	}

	fn chain(&self) -> impl Iterator<Item = &bindings::VACodedBufferSegment> + Clone {
		// SAFETY: libva supplies null or pointers to live segment descriptors.
		// The exclusive map keeps their links stable until this borrow ends.
		unsafe {
			std::iter::successors(self.head.as_ref(), |s| {
				s.next.cast::<bindings::VACodedBufferSegment>().as_ref()
			})
		}
	}

	/// Returns the segments in bitstream order.
	pub fn iter(&self) -> impl Iterator<Item = MappedCodedSegment<'_>> + Clone {
		self.chain().map(|s| MappedCodedSegment {
			status: s.status,
			buf: match s.size {
				0 => &[],
				// SAFETY: libva owns the payload until unmap. The chain
				// validation checked the non-null pointer and slice length.
				n => unsafe { std::slice::from_raw_parts(s.buf.cast(), n as usize) },
			},
		})
	}
}

impl<'p> Drop for MappedCodedBuffer<'p> {
	fn drop(&mut self) {
		let display = self.buffer.context.display();
		// Safe because `new` mapped the buffer, and no segment borrowed from `self` outlives it.
		let status = va_check(unsafe { display.api().vaUnmapBuffer(display.handle(), self.buffer.id()) });

		if let Err(e) = status {
			error!("vaUnmapBuffer failed: {e}");
		}
	}
}

#[cfg(test)]
mod test;
