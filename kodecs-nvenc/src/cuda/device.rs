//! The CUDA calls this crate makes, behind a trait so tests run them without a driver.

use std::{ptr::NonNull, sync::Arc};

use cudarc::driver::{
	CudaContext,
	result::{self, DriverError},
	sys::{self, CUDA_MEMCPY2D, CUcontext, CUevent, CUstream},
};

use super::Error;
use super::Status;

/// A CUDA context, shared by everything allocated in it.
pub(crate) trait Device: Send + Sync {
	fn ordinal(&self) -> usize;

	/// The context's handle, which every opener of a device's primary context shares.
	fn context(&self) -> CUcontext;

	/// Make the context current on this thread, as each call below requires.
	fn bind(&self) -> Result<(), Error>;

	/// Allocate `len` bytes.
	///
	/// # Safety
	///
	/// The context must be current.
	unsafe fn alloc(&self, len: usize) -> Result<u64, Error>;

	/// Free an allocation. A failure leaks it, which no caller could act on.
	///
	/// # Safety
	///
	/// The context must be current, `address` must come from [`alloc`](Self::alloc), and nothing
	/// may use it again.
	unsafe fn free(&self, address: u64);

	/// Allocate `len` bytes of page-locked host memory, with unspecified contents.
	///
	/// # Safety
	///
	/// The context must be current.
	unsafe fn alloc_host(&self, len: usize) -> Result<NonNull<u8>, Error>;

	/// Free page-locked memory. A failure leaks it, which no caller could act on.
	///
	/// # Safety
	///
	/// The context must be current, `address` must come from [`alloc_host`](Self::alloc_host) with
	/// this `len`, and nothing may use it again.
	unsafe fn free_host(&self, address: NonNull<u8>, len: usize);

	/// # Safety
	///
	/// The context must be current.
	unsafe fn create_stream(&self) -> Result<CUstream, Error>;

	/// # Safety
	///
	/// The context must be current, and nothing may use `stream` again.
	unsafe fn destroy_stream(&self, stream: CUstream);

	/// Queue `copy` on `stream`.
	///
	/// # Safety
	///
	/// The context must be current and own `stream`, and both sides of `copy` must stay valid until
	/// [`synchronize`](Self::synchronize) succeeds.
	unsafe fn copy(&self, copy: &CUDA_MEMCPY2D, stream: CUstream) -> Result<(), Error>;

	/// Copy from the host on the legacy default stream. On return the host bytes are free.
	///
	/// # Safety
	///
	/// The context must be current and `copy` must go from host to device. The source must be
	/// readable until return. On success keep the destination until the default stream finishes.
	/// On error, the destination may still be busy and must be retired by the caller.
	unsafe fn copy_from_host(&self, copy: &CUDA_MEMCPY2D) -> Result<(), Error>;

	/// Wait for everything queued on `stream`.
	///
	/// # Safety
	///
	/// The context must be current and own `stream`.
	unsafe fn synchronize(&self, stream: CUstream) -> Result<(), Error>;

	/// # Safety
	///
	/// The context must be current.
	unsafe fn create_event(&self) -> Result<CUevent, Error>;

	/// # Safety
	///
	/// The context must be current, and nothing may use `event` again. Work it recorded, or that
	/// waits for it, may still run.
	unsafe fn destroy_event(&self, event: CUevent);

	/// Have `event` happen once everything queued on `stream` is done.
	///
	/// # Safety
	///
	/// The context must be current and own both.
	unsafe fn record_event(&self, event: CUevent, stream: CUstream) -> Result<(), Error>;

	/// Wait for `event`.
	///
	/// # Safety
	///
	/// The context must be current and own `event`.
	unsafe fn synchronize_event(&self, event: CUevent) -> Result<(), Error>;

	/// Make everything queued on `stream` from here on wait for `event`.
	///
	/// # Safety
	///
	/// The context must be current and own both.
	unsafe fn wait_event(&self, event: CUevent, stream: CUstream) -> Result<(), Error>;
}

pub(super) fn error(call: &'static str, DriverError(result): DriverError) -> Error {
	Error::Call {
		call,
		status: Status(result as u32),
	}
}

impl Device for CudaContext {
	fn ordinal(&self) -> usize {
		CudaContext::ordinal(self)
	}

	fn context(&self) -> CUcontext {
		self.cu_ctx()
	}

	fn bind(&self) -> Result<(), Error> {
		// Not `bind_to_thread`, which fails with any error another user of the context recorded.
		//
		// SAFETY: `self` retains the context.
		unsafe { result::ctx::set_current(self.cu_ctx()) }.map_err(|e| error("cuCtxSetCurrent", e))
	}

	unsafe fn alloc(&self, len: usize) -> Result<u64, Error> {
		// SAFETY: the caller made the context current.
		unsafe { result::malloc_sync(len) }.map_err(|e| error("cuMemAlloc", e))
	}

	unsafe fn free(&self, address: u64) {
		// SAFETY: the caller made the context current and gives up the allocation.
		let _ = unsafe { result::free_sync(address) };
	}

	unsafe fn alloc_host(&self, len: usize) -> Result<NonNull<u8>, Error> {
		// SAFETY: the caller made the context current.
		let address = unsafe { result::malloc_host(len, 0) }.map_err(|e| error("cuMemHostAlloc", e))?;
		NonNull::new(address.cast()).ok_or_else(|| Error::Invalid("cuMemHostAlloc returned a null address".into()))
	}

	unsafe fn free_host(&self, address: NonNull<u8>, _: usize) {
		// SAFETY: the caller made the context current and gives up the allocation.
		let _ = unsafe { result::free_host(address.as_ptr().cast()) };
	}

	unsafe fn create_stream(&self) -> Result<CUstream, Error> {
		result::stream::create(result::stream::StreamKind::NonBlocking).map_err(|e| error("cuStreamCreate", e))
	}

	unsafe fn destroy_stream(&self, stream: CUstream) {
		// SAFETY: the caller made the context current and gives up the stream.
		let _ = unsafe { result::stream::destroy(stream) };
	}

	unsafe fn copy(&self, copy: &CUDA_MEMCPY2D, stream: CUstream) -> Result<(), Error> {
		// SAFETY: the caller vouches for both sides, the context, and the stream.
		unsafe { sys::cuMemcpy2DAsync_v2(copy, stream) }
			.result()
			.map_err(|e| error("cuMemcpy2DAsync", e))
	}

	unsafe fn copy_from_host(&self, copy: &CUDA_MEMCPY2D) -> Result<(), Error> {
		// SAFETY: the caller vouches for the current context and both memory ranges.
		unsafe { sys::cuMemcpy2D_v2(copy) }
			.result()
			.map_err(|e| error("cuMemcpy2D", e))
	}

	unsafe fn synchronize(&self, stream: CUstream) -> Result<(), Error> {
		// SAFETY: the caller vouches for the context and the stream.
		unsafe { result::stream::synchronize(stream) }.map_err(|e| error("cuStreamSynchronize", e))
	}

	unsafe fn create_event(&self) -> Result<CUevent, Error> {
		result::event::create(sys::CUevent_flags::CU_EVENT_DISABLE_TIMING).map_err(|e| error("cuEventCreate", e))
	}

	unsafe fn destroy_event(&self, event: CUevent) {
		// SAFETY: the caller gives up a live event in this context.
		let _ = unsafe { result::event::destroy(event) };
	}

	unsafe fn record_event(&self, event: CUevent, stream: CUstream) -> Result<(), Error> {
		// SAFETY: both handles belong to the current context.
		unsafe { result::event::record(event, stream) }.map_err(|e| error("cuEventRecord", e))
	}

	unsafe fn synchronize_event(&self, event: CUevent) -> Result<(), Error> {
		// SAFETY: the caller keeps the recorded event live for the wait.
		unsafe { result::event::synchronize(event) }.map_err(|e| error("cuEventSynchronize", e))
	}

	unsafe fn wait_event(&self, event: CUevent, stream: CUstream) -> Result<(), Error> {
		// SAFETY: the caller vouches for the context and both handles.
		unsafe { result::stream::wait_event(stream, event, sys::CUevent_wait_flags::CU_EVENT_WAIT_DEFAULT) }
			.map_err(|e| error("cuStreamWaitEvent", e))
	}
}

/// A stream of its own, so its work never waits for another thread's, as the legacy default stream
/// would. Destroyed on drop.
pub(crate) struct Stream {
	device: Arc<dyn Device>,
	raw: CUstream,
}

impl Stream {
	/// The legacy default stream, whose queued work `NvEncMapInputResource` orders after.
	pub(crate) const DEFAULT: CUstream = std::ptr::null_mut();

	/// `CU_STREAM_PER_THREAD`: the calling thread's own stream in the current context, which always
	/// exists.
	pub(crate) const PER_THREAD: CUstream = std::ptr::without_provenance_mut(2);

	pub(crate) fn new(device: &Arc<dyn Device>) -> Result<Self, Error> {
		device.bind()?;
		// SAFETY: the context is current.
		let raw = unsafe { device.create_stream() }?;
		Ok(Self {
			device: device.clone(),
			raw,
		})
	}

	pub(crate) fn raw(&self) -> CUstream {
		self.raw
	}
}

impl Drop for Stream {
	fn drop(&mut self) {
		if self.device.bind().is_ok() {
			// SAFETY: the context is current, and the stream is destroyed once.
			unsafe { self.device.destroy_stream(self.raw) };
		}
	}
}

/// Marks a point in a stream's work. Destroyed on drop, which CUDA allows while that work, or work
/// waiting for it, still runs.
pub(crate) struct Event {
	device: Arc<dyn Device>,
	raw: CUevent,
}

// SAFETY: an event belongs to its CUDA context, not to a thread, and every call on it binds that
// context first.
unsafe impl Send for Event {}

impl Event {
	pub(crate) fn new(device: &Arc<dyn Device>) -> Result<Self, Error> {
		device.bind()?;
		// SAFETY: the context is current.
		let raw = unsafe { device.create_event() }?;
		Ok(Self {
			device: device.clone(),
			raw,
		})
	}

	/// Have it happen once everything queued on `stream` is done.
	///
	/// # Safety
	///
	/// `stream` must belong to the event's context.
	pub(crate) unsafe fn record(&self, stream: CUstream) -> Result<(), Error> {
		self.device.bind()?;
		// SAFETY: the context is current, and the caller vouches for the stream.
		unsafe { self.device.record_event(self.raw, stream) }
	}

	pub(crate) fn synchronize(&self) -> Result<(), Error> {
		self.device.bind()?;
		// SAFETY: the context is current.
		unsafe { self.device.synchronize_event(self.raw) }
	}

	/// Make everything queued on `stream`, one of the streams every context has, wait for it.
	pub(crate) fn order(&self, stream: CUstream) -> Result<(), Error> {
		self.device.bind()?;
		// SAFETY: the context is current, and has `stream`.
		unsafe { self.device.wait_event(self.raw, stream) }
	}
}

impl Drop for Event {
	fn drop(&mut self) {
		if self.device.bind().is_ok() {
			// SAFETY: the context is current, and the event is destroyed once.
			unsafe { self.device.destroy_event(self.raw) };
		}
	}
}
