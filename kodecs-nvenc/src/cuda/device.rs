//! The CUDA calls this crate makes, behind a trait so tests run them without a driver.

use std::sync::Arc;

use cudarc::driver::{
	result::{self, DriverError},
	sys::{self, CUcontext, CUevent, CUstream, CUDA_MEMCPY2D},
	CudaContext,
};

use super::Error;
use crate::cuvid::Status;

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

	/// Wait for everything queued on `stream`.
	///
	/// # Safety
	///
	/// The context must be current and own `stream`.
	unsafe fn synchronize(&self, stream: CUstream) -> Result<(), Error>;

	/// Create an event used to guard an asynchronous copy.
	unsafe fn create_event(&self) -> Result<CUevent, Error>;

	/// Record `event` after all work queued on `stream`.
	unsafe fn record_event(&self, event: CUevent, stream: CUstream) -> Result<(), Error>;

	/// Wait for an event on the host.
	unsafe fn synchronize_event(&self, event: CUevent) -> Result<(), Error>;

	/// Queue a stream wait for an event.
	///
	/// # Safety
	///
	/// The context must be current and own `stream`. The event remains live until the queued wait
	/// has completed.
	unsafe fn wait_event(&self, event: CUevent, stream: CUstream) -> Result<(), Error>;

	/// Destroy an event. CUDA permits this while its work is still pending.
	unsafe fn destroy_event(&self, event: CUevent);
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

	unsafe fn synchronize(&self, stream: CUstream) -> Result<(), Error> {
		// SAFETY: the caller vouches for the context and the stream.
		unsafe { result::stream::synchronize(stream) }.map_err(|e| error("cuStreamSynchronize", e))
	}

	unsafe fn create_event(&self) -> Result<CUevent, Error> {
		result::event::create(sys::CUevent_flags::CU_EVENT_DEFAULT).map_err(|e| error("cuEventCreate", e))
	}

	unsafe fn record_event(&self, event: CUevent, stream: CUstream) -> Result<(), Error> {
		result::event::record(event, stream).map_err(|e| error("cuEventRecord", e))
	}

	unsafe fn synchronize_event(&self, event: CUevent) -> Result<(), Error> {
		result::event::synchronize(event).map_err(|e| error("cuEventSynchronize", e))
	}

	unsafe fn wait_event(&self, event: CUevent, stream: CUstream) -> Result<(), Error> {
		// SAFETY: the caller made the context current and keeps both handles live.
		unsafe { result::stream::wait_event(stream, event, sys::CUevent_wait_flags::CU_EVENT_WAIT_DEFAULT) }
			.map_err(|e| error("cuStreamWaitEvent", e))
	}

	unsafe fn destroy_event(&self, event: CUevent) {
		let _ = result::event::destroy(event);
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
