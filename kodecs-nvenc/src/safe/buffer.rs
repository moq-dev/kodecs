//! Defines traits and types for dealing with input and output buffers.

use std::{ffi::c_void, mem::ManuallyDrop, ptr, rc::Rc};

use super::{
	encoder::Encoder,
	result::{EncodeError, ErrorKind, StatusExt},
	session::Session,
};
use crate::sys::nvEncodeAPI::{
	NV_ENC_BUFFER_FORMAT, NV_ENC_CREATE_BITSTREAM_BUFFER, NV_ENC_CREATE_BITSTREAM_BUFFER_VER,
	NV_ENC_CREATE_INPUT_BUFFER, NV_ENC_CREATE_INPUT_BUFFER_VER, NV_ENC_INPUT_RESOURCE_TYPE, NV_ENC_LOCK_BITSTREAM,
	NV_ENC_LOCK_BITSTREAM_VER, NV_ENC_LOCK_INPUT_BUFFER, NV_ENC_LOCK_INPUT_BUFFER_VER, NV_ENC_MAP_INPUT_RESOURCE,
	NV_ENC_MAP_INPUT_RESOURCE_VER, NV_ENC_PIC_TYPE, NV_ENC_REGISTER_RESOURCE, NV_ENC_REGISTER_RESOURCE_VER,
};

pub(crate) mod sealed {
	pub trait Input {
		/// Give up an input the driver may still be reading: leak its handle, but
		/// release its encoder reference so the session can still be destroyed.
		fn abandon(self);
	}
}

/// An input buffer created or registered by this crate.
///
/// This trait is sealed so safe callers cannot forge driver handles.
///
/// ```compile_fail
/// use std::rc::Rc;
/// use kodecs_nvenc::{Encoder, EncoderInput};
/// struct Forged;
/// impl EncoderInput for Forged {
///     fn pitch(&self) -> u32 { 0 }
///     fn handle(&mut self) -> *mut std::ffi::c_void { std::ptr::null_mut() }
///     fn encoder(&self) -> &Rc<Encoder> { unimplemented!() }
/// }
/// ```
pub trait EncoderInput: sealed::Input {
	/// Get the pitch (AKA stride) of the input resource.
	fn pitch(&self) -> u32;

	/// Get the handle of the input resource.
	fn handle(&mut self) -> *mut c_void;

	/// Get the encoder that owns this input.
	fn encoder(&self) -> &Rc<Encoder>;
}

/// Functions for creating input and output buffers.
impl Session {
	/// Create a [`Buffer`].
	///
	/// See [NVIDIA docs](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-video-encoder-api-prog-guide/index.html#creating-resources-required-to-hold-input-output-data).
	///
	/// # Errors
	///
	/// Could error if the `width`, `height`, or `buffer_format` is invalid,
	/// or if we run out of memory.
	///
	/// See [`Session::encode_picture`] for a complete encoding example.
	pub fn create_input_buffer(&self) -> Result<Buffer, EncodeError> {
		let mut create_input_buffer_params = NV_ENC_CREATE_INPUT_BUFFER {
			version: NV_ENC_CREATE_INPUT_BUFFER_VER,
			width: self.width,
			height: self.height,
			bufferFmt: self.buffer_format,
			inputBuffer: ptr::null_mut(),
			..Default::default()
		};
		unsafe { (self.encoder.api.create_input_buffer)(self.encoder.ptr, &mut create_input_buffer_params) }
			.result(&self.encoder)?;
		Ok(Buffer {
			ptr: create_input_buffer_params.inputBuffer,
			pitch: self.width,
			encoder: self.encoder.clone(),
		})
	}

	/// Create a [`Bitstream`].
	///
	/// See [NVIDIA docs](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-video-encoder-api-prog-guide/index.html#creating-resources-required-to-hold-input-output-data).
	///
	/// # Errors
	///
	/// Returns a driver error if the output buffer cannot be allocated.
	///
	/// See [`Session::encode_picture`] for a complete encoding example.
	pub fn create_output_bitstream(&self) -> Result<Bitstream, EncodeError> {
		let mut create_bitstream_buffer_params = NV_ENC_CREATE_BITSTREAM_BUFFER {
			version: NV_ENC_CREATE_BITSTREAM_BUFFER_VER,
			bitstreamBuffer: ptr::null_mut(),
			..Default::default()
		};
		unsafe { (self.encoder.api.create_bitstream_buffer)(self.encoder.ptr, &mut create_bitstream_buffer_params) }
			.result(&self.encoder)?;
		Ok(Bitstream {
			ptr: create_bitstream_buffer_params.bitstreamBuffer,
			encoder: self.encoder.clone(),
		})
	}

	/// Create a [`RegisteredResource`].
	///
	/// This function is generic in the marker. This is so that you can
	/// optionally put a value on the [`RegisteredResource`] to make sure that
	/// value does not get dropped while the resource is registered.
	///
	/// See [NVIDIA docs](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-video-encoder-api-prog-guide/index.html#input-buffers-allocated-externally).
	///
	/// `allocation_height` is the number of luma rows the allocation holds,
	/// which can exceed the session's encoded height (a CUDA decoder may
	/// allocate 1088 rows for a 1080-row picture). NVENC locates every later
	/// plane from it, such as the NV12 chroma plane at `allocation_height`
	/// rows of `pitch` bytes, and encodes only the session's rows.
	///
	/// # Errors
	///
	/// Returns [`ErrorKind::InvalidParam`] when `allocation_height` is below the
	/// session's encoded height, or a driver error if registration fails, the
	/// resource is invalid, or we run out of memory. A failed registration
	/// releases `marker`. Mapping errors surface from [`RegisteredResource::map`].
	///
	/// # Safety
	///
	/// `resource_to_register` must identify a live allocation of the requested
	/// type, the session's width, and `allocation_height` luma rows. `marker`
	/// must own everything needed to keep that allocation valid until the
	/// returned resource is dropped. For a CUDA device pointer, supply the
	/// stride in bytes (a multiple of four), with storage for every plane at
	/// `allocation_height`. Synchronize writes before mapping and do not write
	/// to the allocation until it is unmapped.
	pub unsafe fn register_generic_resource<T>(
		&self,
		marker: T,
		resource_type: NV_ENC_INPUT_RESOURCE_TYPE,
		resource_to_register: *mut c_void,
		pitch: u32,
		allocation_height: u32,
	) -> Result<RegisteredResource<T>, EncodeError> {
		if allocation_height < self.height {
			return Err(EncodeError::new(
				ErrorKind::InvalidParam,
				Some("allocation shorter than the encoded picture".into()),
			));
		}
		let mut params = NV_ENC_REGISTER_RESOURCE {
			version: NV_ENC_REGISTER_RESOURCE_VER,
			resourceType: resource_type,
			width: self.width,
			height: allocation_height,
			pitch,
			resourceToRegister: resource_to_register,
			bufferFormat: self.buffer_format,
			..Default::default()
		};
		// A failed registration holds nothing, so `marker` is released.
		unsafe { (self.encoder.api.register_resource)(self.encoder.ptr, &mut params) }.result(&self.encoder)?;
		Ok(RegisteredResource {
			reg_ptr: params.registeredResource,
			encoder: self.encoder.clone(),
			marker: ManuallyDrop::new(marker),
			mapped: false,
			pitch,
		})
	}
}

/// Abstraction around input buffer allocated using
/// the NVIDIA Video Encoder API.
///
/// The buffer is automatically destroyed when dropped. It shares its session's
/// driver handle, which is not thread-safe, so it cannot leave its thread:
///
/// ```compile_fail,E0277
/// fn is_send<T: Send>() {}
/// is_send::<kodecs_nvenc::Buffer>();
/// ```
#[derive(Debug)]
pub struct Buffer {
	pub(crate) ptr: *mut c_void,
	pitch: u32,
	encoder: Rc<Encoder>,
}

impl Buffer {
	/// Lock the input buffer.
	///
	/// On a successful lock you get a [`BufferLock`] which can be used to write
	/// data to the input buffer. On drop, [`BufferLock`] will unlock the
	/// buffer. Use [`BufferLock::pitch`] when copying rows into it.
	///
	/// This function will block until a lock is acquired.
	///
	/// See [NVIDIA docs](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-video-encoder-api-prog-guide/index.html#input-buffers-allocated-through-nvidia-video-encoder-interface).
	///
	/// # Errors
	///
	/// Could error if we run out of memory.
	///
	/// See [`Session::encode_picture`] for a complete encoding example.
	pub fn lock(&mut self) -> Result<BufferLock<'_>, EncodeError> {
		let mut lock_input_buffer_params = NV_ENC_LOCK_INPUT_BUFFER {
			version: NV_ENC_LOCK_INPUT_BUFFER_VER,
			inputBuffer: self.ptr,
			..Default::default()
		};
		unsafe { (self.encoder.api.lock_input_buffer)(self.encoder.ptr, &mut lock_input_buffer_params) }
			.result(&self.encoder)?;

		let data_ptr = lock_input_buffer_params.bufferDataPtr;
		let pitch = lock_input_buffer_params.pitch;
		self.pitch = pitch;

		Ok(BufferLock {
			buffer: self,
			data_ptr,
			pitch,
		})
	}
}

impl Drop for Buffer {
	fn drop(&mut self) {
		let _ = unsafe { (self.encoder.api.destroy_input_buffer)(self.encoder.ptr, self.ptr) }.result(&self.encoder);
	}
}

impl sealed::Input for Buffer {
	fn abandon(self) {
		// Skip `Drop`: destroying the buffer could free memory the driver still reads.
		let this = ManuallyDrop::new(self);
		// SAFETY: read once from a value whose destructor never runs.
		drop(unsafe { ptr::read(&this.encoder) });
	}
}

impl EncoderInput for Buffer {
	fn pitch(&self) -> u32 {
		self.pitch
	}

	fn handle(&mut self) -> *mut c_void {
		self.ptr
	}

	fn encoder(&self) -> &Rc<Encoder> {
		&self.encoder
	}
}

/// An RAII lock on the input buffer.
///
/// This type is created via [`Buffer::lock`].
/// The purpose of this type is similar to [`std::sync::MutexGuard`] -
/// it automatically unlocks the buffer when the lock goes out of scope.
#[derive(Debug)]
pub struct BufferLock<'a> {
	buffer: &'a Buffer,
	data_ptr: *mut c_void,
	pitch: u32,
}

impl BufferLock<'_> {
	/// The row stride (pitch), in bytes, NVENC chose for this input buffer. It
	/// may exceed the visible width, so a tightly-packed frame must be written
	/// row by row at this stride. See [`write_rows`](Self::write_rows).
	#[must_use]
	pub fn pitch(&self) -> u32 {
		self.pitch
	}

	/// Copy `rows` rows of `row_bytes` bytes each from tightly-packed `src` into
	/// the buffer, starting at byte offset `dst_offset` and placing successive
	/// rows `dst_stride` bytes apart. This is the pitched write needed for planar
	/// input (e.g. IYUV) whose plane row stride differs from the visible width.
	///
	/// # Safety
	///
	/// `dst_offset + (rows - 1) * dst_stride + row_bytes` must be within the
	/// buffer, `src` must hold at least `rows * row_bytes` bytes, and
	/// `row_bytes <= dst_stride`.
	pub unsafe fn write_rows(
		&mut self,
		dst_offset: usize,
		dst_stride: usize,
		src: &[u8],
		row_bytes: usize,
		rows: usize,
	) {
		let base = self.data_ptr.cast::<u8>();
		for row in 0..rows {
			let src_row = &src[row * row_bytes..row * row_bytes + row_bytes];
			unsafe {
				src_row
					.as_ptr()
					.copy_to_nonoverlapping(base.add(dst_offset + row * dst_stride), row_bytes);
			}
		}
	}
}

impl Drop for BufferLock<'_> {
	fn drop(&mut self) {
		let _ = unsafe { (self.buffer.encoder.api.unlock_input_buffer)(self.buffer.encoder.ptr, self.buffer.ptr) }
			.result(&self.buffer.encoder);
	}
}

/// Abstraction around the output bitstream buffer that
/// is used as the output of the encoding.
///
/// The buffer is automatically destroyed when dropped. It shares its session's
/// driver handle, which is not thread-safe, so it cannot leave its thread:
///
/// ```compile_fail,E0277
/// fn is_send<T: Send>() {}
/// is_send::<kodecs_nvenc::Bitstream>();
/// ```
#[derive(Debug)]
pub struct Bitstream {
	pub(crate) ptr: *mut c_void,
	pub(crate) encoder: Rc<Encoder>,
}

impl Bitstream {
	/// Lock the output bitstream.
	///
	/// Read the encoded bytes through [`BitstreamLock::data`].
	///
	/// This function will block until a lock is acquired.
	///
	/// See [NVIDIA docs](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-video-encoder-api-prog-guide/index.html#retrieving-encoded-output).
	///
	/// # Errors
	///
	/// Could error if we run out of memory.
	pub fn lock(&mut self) -> Result<BitstreamLock<'_>, EncodeError> {
		// Lock bitstream.
		let mut lock_bitstream_buffer_params = NV_ENC_LOCK_BITSTREAM {
			version: NV_ENC_LOCK_BITSTREAM_VER,
			outputBitstream: self.ptr,
			..Default::default()
		};
		unsafe { (self.encoder.api.lock_bitstream)(self.encoder.ptr, &mut lock_bitstream_buffer_params) }
			.result(&self.encoder)?;

		let data_ptr = lock_bitstream_buffer_params.bitstreamBufferPtr.cast::<u8>();
		let data_size = lock_bitstream_buffer_params.bitstreamSizeInBytes as usize;
		// SAFETY: the driver keeps the output valid until the unlock `BitstreamLock` performs on drop.
		let Some(data) = (unsafe { locked_data(data_ptr, data_size) }) else {
			// The caller never receives a lock to drop, so unlock here.
			let _ = unsafe { (self.encoder.api.unlock_bitstream)(self.encoder.ptr, self.ptr) }.result(&self.encoder);
			return Err(EncodeError::new(
				ErrorKind::InvalidPtr,
				Some("the driver locked a non-empty bitstream at a null address".into()),
			));
		};

		Ok(BitstreamLock {
			bitstream: self,
			data,
			picture_type: lock_bitstream_buffer_params.pictureType,
		})
	}

	/// Give up a bitstream the driver may still write: leak its handle, but
	/// release its encoder reference so the session can still be destroyed.
	pub(crate) fn abandon(self) {
		let this = ManuallyDrop::new(self);
		// SAFETY: read once from a value whose destructor never runs.
		drop(unsafe { ptr::read(&this.encoder) });
	}
}

impl Drop for Bitstream {
	fn drop(&mut self) {
		let _ =
			unsafe { (self.encoder.api.destroy_bitstream_buffer)(self.encoder.ptr, self.ptr) }.result(&self.encoder);
	}
}

/// The bytes the driver locked, empty for an empty output. `None` for a null
/// address with a nonzero size, which no slice can describe.
///
/// # Safety
///
/// A non-null `ptr` must be valid for reads of `len` bytes for `'a`.
unsafe fn locked_data<'a>(ptr: *const u8, len: usize) -> Option<&'a [u8]> {
	if len == 0 {
		// An empty output may come with a null address, which a slice must not hold.
		return Some(&[]);
	}
	if ptr.is_null() {
		return None;
	}
	Some(unsafe { std::slice::from_raw_parts(ptr, len) })
}

/// An RAII lock on the output bitstream buffer.
///
/// This type is created via [`Bitstream::lock`].
/// The purpose of this type is similar to [`std::sync::MutexGuard`] -
/// it automatically unlocks the buffer when the lock goes out of scope.
#[derive(Debug)]
pub struct BitstreamLock<'a> {
	bitstream: &'a Bitstream,
	data: &'a [u8],
	pub(super) picture_type: NV_ENC_PIC_TYPE,
}

impl BitstreamLock<'_> {
	/// Getter for the data contained in the output bitstream.
	#[must_use]
	pub fn data(&self) -> &[u8] {
		self.data
	}
}

impl Drop for BitstreamLock<'_> {
	fn drop(&mut self) {
		let _ =
			unsafe { (self.bitstream.encoder.api.unlock_bitstream)(self.bitstream.encoder.ptr, self.bitstream.ptr) }
				.result(&self.bitstream.encoder);
	}
}

/// An external resource registered with one session.
///
/// The Encoder API exposes a way to use input buffers allocated externally,
/// for example through CUDA or OpenGL. Register the allocation once, then
/// [`map`](Self::map) it for each encode: registration is the expensive half,
/// and NVENC forbids touching the allocation only while it is mapped.
///
/// The resource is unregistered when dropped, and only then is its owner
/// released. The external buffer memory should still be properly destroyed
/// by the client.
///
/// Like the session it belongs to, it cannot leave its thread:
///
/// ```compile_fail,E0277
/// fn is_send<T: Send>() {}
/// is_send::<kodecs_nvenc::RegisteredResource<()>>();
/// ```
#[derive(Debug)]
pub struct RegisteredResource<T> {
	reg_ptr: *mut c_void,
	encoder: Rc<Encoder>,
	// Dropped only once the resource is unregistered.
	marker: ManuallyDrop<T>,
	/// Set before a mapping is handed out and cleared only once it unmaps, so a
	/// mapping that never does (forgotten, abandoned, or failed) leaves the
	/// registration and the owner of its memory leaked rather than released.
	mapped: bool,
	pitch: u32,
}

impl<T> RegisteredResource<T> {
	/// Map the resource for one [`Session::encode_picture`]. It is unmapped when
	/// the returned input drops, which [`Submission::finish`](super::Submission::finish)
	/// hands back once NVENC has finished reading it; write the allocation only
	/// while it is unmapped.
	///
	/// Mapping waits for CUDA work on the default stream to finish; work on any
	/// other stream must be synchronized first.
	///
	/// # Errors
	///
	/// Could error if the driver cannot map the resource; the registration
	/// stays usable. Errors with [`ErrorKind::InvalidCall`](super::ErrorKind::InvalidCall)
	/// if an earlier mapping was never unmapped, because it was forgotten,
	/// abandoned, or failed to unmap: NVENC may still hold it, so the
	/// registration is retired and its allocation must not be written again.
	pub fn map(&mut self) -> Result<MappedResource<'_, T>, EncodeError> {
		if self.mapped {
			return Err(EncodeError::new(
				ErrorKind::InvalidCall,
				Some("an earlier mapping was never unmapped".into()),
			));
		}
		let mut params = NV_ENC_MAP_INPUT_RESOURCE {
			version: NV_ENC_MAP_INPUT_RESOURCE_VER,
			registeredResource: self.reg_ptr,
			mappedResource: ptr::null_mut(),
			mappedBufferFmt: NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_UNDEFINED,
			..Default::default()
		};
		unsafe { (self.encoder.api.map_input_resource)(self.encoder.ptr, &mut params) }.result(&self.encoder)?;
		self.mapped = true;
		Ok(MappedResource {
			registration: self,
			map_ptr: params.mappedResource,
		})
	}
}

impl<T> Drop for RegisteredResource<T> {
	fn drop(&mut self) {
		// NVENC may still read a mapping that never unmapped.
		if self.mapped {
			return;
		}
		// NVENC may still refer to an allocation it failed to unregister, so
		// leak its owner rather than free it.
		if unsafe { (self.encoder.api.unregister_resource)(self.encoder.ptr, self.reg_ptr) }
			.result(&self.encoder)
			.is_ok()
		{
			// SAFETY: dropped once, here, and never touched again.
			unsafe { ManuallyDrop::drop(&mut self.marker) };
		}
	}
}

/// A [`RegisteredResource`] mapped for one encode, unmapped on drop.
#[derive(Debug)]
pub struct MappedResource<'a, T> {
	registration: &'a mut RegisteredResource<T>,
	map_ptr: *mut c_void,
}

impl<T> MappedResource<'_, T> {
	/// Unmap now, reporting a failure that dropping would swallow.
	///
	/// # Errors
	///
	/// Could error if the driver cannot unmap the resource. NVENC may then
	/// still hold it, so the registration and its allocation are leaked and
	/// the allocation must not be written again.
	pub fn unmap(self) -> Result<(), EncodeError> {
		ManuallyDrop::new(self).release()
	}

	/// A failed unmap leaves the registration marked mapped: unregistering or
	/// freeing it could release memory NVENC still holds.
	fn release(&mut self) -> Result<(), EncodeError> {
		let encoder = &self.registration.encoder;
		unsafe { (encoder.api.unmap_input_resource)(encoder.ptr, self.map_ptr) }.result(encoder)?;
		self.registration.mapped = false;
		Ok(())
	}
}

impl<T> Drop for MappedResource<'_, T> {
	fn drop(&mut self) {
		let _ = self.release();
	}
}

impl<T> sealed::Input for MappedResource<'_, T> {
	/// Never unmap, so the registration stays marked mapped and is never
	/// unregistered or released.
	fn abandon(self) {
		std::mem::forget(self);
	}
}

impl<T> EncoderInput for MappedResource<'_, T> {
	fn pitch(&self) -> u32 {
		self.registration.pitch
	}

	fn handle(&mut self) -> *mut c_void {
		self.map_ptr
	}

	fn encoder(&self) -> &Rc<Encoder> {
		&self.registration.encoder
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn locked_data_never_builds_a_slice_from_null() {
		// An empty output may carry any address; a null one still reads as empty.
		assert_eq!(unsafe { locked_data(ptr::null(), 0) }, Some(&[][..]));
		assert_eq!(unsafe { locked_data(ptr::null(), 4) }, None);
		let bytes = [1u8, 2, 3];
		assert_eq!(unsafe { locked_data(bytes.as_ptr(), 3) }, Some(&bytes[..]));
		assert_eq!(unsafe { locked_data(bytes.as_ptr(), 0) }, Some(&[][..]));
	}
}
