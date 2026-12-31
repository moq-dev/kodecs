// Copyright 2022, 2024 The ChromiumOS Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

//! Helpers around `VABuffer`s.

use std::rc::Rc;
use tracing::error;

use crate::bindings;
use crate::ffi_int;
use crate::va_check;
use crate::Context;
use crate::VaError;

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

/// A driver buffer owned by its context and allocated with `vaCreateBuffer`.
pub(crate) struct Buffer {
	context: Rc<Context>,
	id: bindings::VABufferID,
}

impl Buffer {
	fn create(
		context: Rc<Context>,
		kind: bindings::VABufferType::Type,
		ptr: *mut std::ffi::c_void,
		size: usize,
	) -> Result<Self, VaError> {
		let mut buffer_id = 0;
		let display = context.display();
		// The context belongs to this display. For input, libva copies one element
		// synchronously without writing through its non-const pointer. For coded
		// output a null pointer requests driver-allocated storage.
		va_check(unsafe {
			display.api().vaCreateBuffer(
				display.handle(),
				context.id(),
				kind,
				ffi_int(size)?,
				1,
				ptr,
				&mut buffer_id,
			)
		})?;
		Ok(Self { context, id: buffer_id })
	}

	pub(crate) fn from_param<T: VaParam>(context: Rc<Context>, data: &T) -> Result<Self, VaError> {
		Self::create(
			context,
			T::KIND,
			std::ptr::from_ref(data).cast_mut().cast(),
			std::mem::size_of::<T>(),
		)
	}

	pub(crate) fn from_bytes(
		context: Rc<Context>,
		kind: bindings::VABufferType::Type,
		data: &[u8],
	) -> Result<Self, VaError> {
		let ptr = if data.is_empty() {
			std::ptr::null_mut()
		} else {
			data.as_ptr().cast_mut().cast()
		};
		Self::create(context, kind, ptr, data.len())
	}

	pub fn as_id_vec(buffers: &[Self]) -> Vec<bindings::VABufferID> {
		buffers.iter().map(|buffer| buffer.id).collect()
	}
}

impl Drop for Buffer {
	fn drop(&mut self) {
		// Safe because this buffer was created by `vaCreateBuffer` on this context.
		let status = va_check(unsafe {
			self.context
				.display()
				.api()
				.vaDestroyBuffer(self.context.display().handle(), self.id)
		});
		if let Err(e) = status {
			error!("vaDestroyBuffer failed: {e}");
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
pub struct EncCodedBuffer(Buffer);

impl EncCodedBuffer {
	pub(crate) fn new(context: Rc<Context>, size: usize) -> Result<Self, VaError> {
		Ok(Self(Buffer::create(
			context,
			bindings::VABufferType::VAEncCodedBufferType,
			std::ptr::null_mut(),
			size,
		)?))
	}

	pub fn id(&self) -> bindings::VABufferID {
		self.0.id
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
	/// Each segment's status and bytes, valid while the buffer stays mapped.
	segments: Vec<(u32, *const u8, usize)>,
	buffer: &'p mut EncCodedBuffer,
}

impl<'p> MappedCodedBuffer<'p> {
	/// Map a 'VAEncCodedBufferType' buffer.
	pub fn new(buffer: &'p mut EncCodedBuffer) -> Result<Self, VaError> {
		let mut addr = std::ptr::null_mut();
		let display = buffer.0.context.display();
		// Safe because `buffer` is a valid coded buffer of `display`, and the exclusive borrow
		// means no other mapping of it is live.
		va_check(unsafe { display.api().vaMapBuffer(display.handle(), buffer.id(), &mut addr) })?;
		// From here on, drop unmaps the buffer, an early return included.
		let mut mapped = Self {
			segments: Vec::new(),
			buffer,
		};

		while !addr.is_null() {
			// Safe since a non-null `addr` is a segment libva mapped, valid while the buffer stays mapped.
			let segment: &bindings::VACodedBufferSegment = unsafe { &*(addr as *const bindings::VACodedBufferSegment) };

			// Lossless: the crate builds only for Linux, whose `usize` holds any `u32`.
			let size = segment.size as usize;
			// No slice spans more than `isize::MAX` bytes, which a 32-bit target's `u32` can pass.
			if isize::try_from(segment.size).is_err() || (size != 0 && segment.buf.is_null()) {
				return Err(VaError::status(bindings::VA_STATUS_ERROR_INVALID_BUFFER));
			}
			mapped.segments.push((segment.status, segment.buf as *const u8, size));

			addr = segment.next;
		}

		Ok(mapped)
	}

	/// Returns the iterator over segments
	pub fn iter(&self) -> impl Iterator<Item = MappedCodedSegment<'_>> + Clone {
		self.segments.iter().map(|&(status, data, size)| MappedCodedSegment {
			status,
			buf: match size {
				0 => &[],
				// Safe since libva maps `size` bytes at the non-null `data` until `self` drops,
				// and the slice borrows `self`.
				_ => unsafe { std::slice::from_raw_parts(data, size) },
			},
		})
	}
}

impl<'p> Drop for MappedCodedBuffer<'p> {
	fn drop(&mut self) {
		let display = self.buffer.0.context.display();
		// Safe because `new` mapped the buffer, and no segment borrowed from `self` outlives it.
		let status = va_check(unsafe { display.api().vaUnmapBuffer(display.handle(), self.buffer.id()) });

		if let Err(e) = status {
			error!("vaUnmapBuffer failed: {e}");
		}
	}
}

#[cfg(test)]
mod test;
