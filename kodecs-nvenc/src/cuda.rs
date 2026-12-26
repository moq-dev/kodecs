//! CUDA contexts and the NV12 [`Buffer`]s NVDEC decodes into and NVENC reads.

use std::{
	any::Any,
	fmt, mem,
	sync::{
		atomic::{AtomicBool, Ordering},
		Arc, Mutex, OnceLock, Weak,
	},
};

use cudarc::driver::{
	result,
	sys::{CUevent, CUmemorytype, CUDA_MEMCPY2D},
	CudaContext,
};

use crate::{cuvid::Status, LoadError};

mod device;
#[cfg(test)]
pub(crate) mod mock;

pub(crate) use device::{Device, Stream};

/// A failed CUDA or NVDEC operation.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
	/// The driver library, or one of its entry points, is missing.
	#[error(transparent)]
	Load(#[from] LoadError),

	/// The driver refused a call.
	#[error("{call}: {status}")]
	Call {
		/// The driver function.
		call: &'static str,
		/// What it answered.
		status: Status,
	},

	/// The caller asked for something no driver call could do, such as an odd NV12 width.
	#[error("{0}")]
	Invalid(String),
}

/// Fail with `call`'s status unless it is `CUDA_SUCCESS`.
pub(crate) fn check(call: &'static str, status: Status) -> Result<(), Error> {
	match status.0 {
		0 => Ok(()),
		_ => Err(Error::Call { call, status }),
	}
}

/// Open device `ordinal`'s primary context, which every opener in the process shares.
///
/// `CudaContext::new` panics on a host without the CUDA driver, so check here first.
///
/// # Errors
///
/// Returns [`Error::Load`] without the driver, and [`Error::Call`] when it has no such device.
pub fn open(ordinal: usize) -> Result<Arc<CudaContext>, Error> {
	#[cfg(target_os = "linux")]
	const CANDIDATES: &[&str] = &["libcuda.so.1", "libcuda.so"];
	#[cfg(not(target_os = "linux"))]
	const CANDIDATES: &[&str] = &[];
	static LIBRARY: OnceLock<libloading::Library> = OnceLock::new();
	// SAFETY: libcuda is a trusted driver library, whose initializers are safe to run.
	unsafe { crate::loader::open(&LIBRARY, CANDIDATES) }?;
	CudaContext::new(ordinal).map_err(|error| device::error("CudaContext::new", error))
}

/// A picture size in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Size {
	/// Pixels per row.
	pub width: u32,
	/// Rows.
	pub height: u32,
}

impl Size {
	/// `width` by `height` pixels.
	#[must_use]
	pub const fn new(width: u32, height: u32) -> Self {
		Self { width, height }
	}

	/// Refuse a size NV12, whose chroma samples cover 2x2 pixels, cannot hold.
	pub(crate) fn check_nv12(self) -> Result<(), Error> {
		if self.width == 0 || self.height == 0 || !self.width.is_multiple_of(2) || !self.height.is_multiple_of(2) {
			return Err(Error::Invalid(format!("{self} is not an even, nonzero NV12 size")));
		}
		Ok(())
	}
}

impl fmt::Display for Size {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}x{}", self.width, self.height)
	}
}

/// The alignment of the rows this module allocates: a multiple of the four bytes NVENC
/// registration requires, wide enough for the GPU to read rows in whole bursts.
const PITCH_ALIGN: u32 = 256;

/// NV12 device memory: [`height`](Self::height) luma rows, then half as many rows of interleaved
/// chroma, all [`pitch`](Self::pitch) bytes apart.
///
/// It is plain `cuMemAlloc` memory, since NVENC refuses to register stream-ordered pool memory.
/// [`Encoder::encode`](crate::encode::Encoder::encode) reads it without a copy. It can be used and
/// dropped on any thread.
///
/// If a queued copy fails to synchronize, it retires both ends of the copy. An encode that
/// fails with [`encode::Error::Ended`](crate::encode::Error::Ended) after taking the buffer also
/// retires it. The driver may still access retired memory, so it is never freed or reused and
/// copying or encoding a retired buffer returns an error.
pub struct Buffer {
	device: Arc<dyn Device>,
	size: Size,
	pitch: u32,
	lease: Lease,
	/// A copy from NVDEC that must finish before this buffer is reused.
	pending: Mutex<Option<Arc<PendingCopy>>>,
	/// A host transfer that must finish before this buffer is reused or dropped.
	host_pending: Mutex<Option<Arc<PendingHostCopy>>>,
}

pub(crate) struct PendingCopy {
	device: Arc<dyn Device>,
	/// The NVDEC decode surface whose post-processing this copy reads.
	picture_index: usize,
	state: Mutex<PendingState>,
	failed: AtomicBool,
}

struct PendingState {
	event: Option<CUevent>,
	surface: Option<MappedSurface>,
}

// CUDA handles are process-wide opaque values. Every operation below binds
// the owning context before using them, so moving these guards between the
// decoder thread and a picture consumer is safe.
unsafe impl Send for PendingCopy {}
unsafe impl Sync for PendingCopy {}

pub(crate) struct PendingHostCopy {
	device: Arc<dyn Device>,
	event: Mutex<Option<CUevent>>,
	owner: Mutex<Option<Arc<dyn Any + Send + Sync>>>,
	buffer_retired: Arc<AtomicBool>,
	host_retired: Arc<AtomicBool>,
	failed: AtomicBool,
}

// CUDA handles are process-wide opaque values. Every operation below binds the owning context
// before using them, so the completion guard can move between the transfer and its consumers.
unsafe impl Send for PendingHostCopy {}
unsafe impl Sync for PendingHostCopy {}

pub(crate) struct MappedSurface {
	pub(crate) api: &'static crate::cuvid::Api,
	pub(crate) raw: crate::sys::cuviddec::CUvideodecoder,
	pub(crate) address: u64,
	/// Owner of the decoder that created this mapped surface.
	pub(crate) owner: Arc<dyn Any + Send + Sync>,
}

unsafe impl Send for MappedSurface {}
unsafe impl Sync for MappedSurface {}

impl PendingCopy {
	pub(crate) fn new(
		device: Arc<dyn Device>,
		picture_index: usize,
		event: CUevent,
		surface: MappedSurface,
	) -> Arc<Self> {
		Arc::new(Self {
			device,
			picture_index,
			state: Mutex::new(PendingState {
				event: Some(event),
				surface: Some(surface),
			}),
			failed: AtomicBool::new(false),
		})
	}

	pub(crate) fn complete(&self) -> Result<(), Error> {
		let mut state = lock(&self.state);
		if self.is_failed() {
			return Err(Error::Invalid("an earlier CUDA event wait failed".into()));
		}
		let Some(event) = state.event else {
			return Ok(());
		};
		self.device.bind()?;
		// SAFETY: this event belongs to the current context.
		unsafe { self.device.synchronize_event(event) }?;
		if let Some(surface) = state.surface.take() {
			// SAFETY: all work using the mapped surface has completed.
			unsafe { (surface.api.unmap_video_frame)(surface.raw, surface.address) };
			drop(surface.owner);
		}
		// SAFETY: the event is complete and no longer referenced.
		unsafe { self.device.destroy_event(event) };
		state.event = None;
		Ok(())
	}

	pub(crate) fn wait_stream(&self, stream: cudarc::driver::sys::CUstream) -> Result<(), Error> {
		if self.is_failed() {
			return Err(Error::Invalid("an earlier CUDA event wait failed".into()));
		}
		let state = lock(&self.state);
		let Some(event) = state.event else {
			return Ok(());
		};
		self.device.bind()?;
		// SAFETY: the context owns `stream`, and `event` stays live in `state` until this wait is
		// either completed by a later host wait or the pending copy is retired.
		let result = unsafe { self.device.wait_event(event, stream) };
		drop(state);
		if let Err(error) = result {
			self.fail();
			return Err(error);
		}
		Ok(())
	}

	pub(crate) fn fail(&self) {
		// Serialize the terminal transition with completion. Once a wait has failed, no later
		// consumer may retry it and accidentally release a surface that the driver may still read.
		let _state = lock(&self.state);
		self.failed.store(true, Ordering::Release);
	}

	pub(crate) fn is_failed(&self) -> bool {
		self.failed.load(Ordering::Acquire)
	}

	pub(crate) fn picture_index(&self) -> usize {
		self.picture_index
	}
}

impl Drop for PendingCopy {
	fn drop(&mut self) {
		// A decoder may be released while a caller still holds a picture. Keep
		// the surface mapped until its copy completes, and leak it on a failed
		// wait rather than releasing it while the driver may still use it.
		if self.complete().is_err() {
			let mut state = lock(&self.state);
			if let Some(surface) = state.surface.take() {
				mem::forget(surface);
			}
			if let Some(event) = state.event.take() {
				let _ = event;
			}
		}
	}
}

/// Page-locked host storage for an NV12 picture.
///
/// CUDA can DMA directly to and from this allocation. Reuse one instance per
/// pipeline slot instead of passing pageable slices to every transfer.
pub struct Pinned {
	context: Arc<CudaContext>,
	ptr: std::ptr::NonNull<u8>,
	len: usize,
	retired: Arc<AtomicBool>,
	pending: Mutex<Option<Arc<PendingHostCopy>>>,
}

// The allocation is ordinary host memory whose access is synchronized by the
// caller's CUDA operation. It can be moved between threads just like a Vec.
unsafe impl Send for Pinned {}
unsafe impl Sync for Pinned {}

impl Pinned {
	/// Allocate `len` bytes of page-locked host memory.
	pub fn new(cuda: &Arc<CudaContext>, len: usize) -> Result<Self, Error> {
		if len == 0 {
			return Err(Error::Invalid("a pinned allocation cannot be empty".into()));
		}
		cuda.bind_to_thread()
			.map_err(|error| device::error("cuCtxSetCurrent", error))?;
		let ptr = unsafe { result::malloc_host(len, 0) }.map_err(|error| device::error("cuMemHostAlloc", error))?;
		let ptr: std::ptr::NonNull<u8> = std::ptr::NonNull::new(ptr.cast())
			.ok_or_else(|| Error::Invalid("CUDA returned a null host allocation".into()))?;
		// `cuMemHostAlloc` leaves the bytes unspecified. Initialize them before
		// exposing safe slices to callers.
		unsafe { ptr.as_ptr().write_bytes(0, len) };
		Ok(Self {
			context: cuda.clone(),
			ptr,
			len,
			retired: Arc::default(),
			pending: Mutex::new(None),
		})
	}

	/// Number of bytes in the allocation.
	#[must_use]
	pub fn len(&self) -> usize {
		self.len
	}

	/// Whether the allocation contains no bytes.
	#[must_use]
	pub fn is_empty(&self) -> bool {
		self.len == 0
	}

	fn retire(&self) {
		self.retired.store(true, Ordering::Release);
	}

	/// Access the host bytes.
	#[must_use]
	pub fn as_slice(&self) -> Result<&[u8], Error> {
		self.wait_pending()?;
		if self.retired.load(Ordering::Acquire) {
			return Err(Error::Invalid("the pinned allocation is retired".into()));
		}
		// SAFETY: CUDA owns a live allocation of exactly `len` bytes.
		Ok(unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) })
	}

	/// Mutably access the host bytes before queuing an upload.
	#[must_use]
	pub fn as_mut_slice(&mut self) -> Result<&mut [u8], Error> {
		self.wait_pending()?;
		if self.retired.load(Ordering::Acquire) {
			return Err(Error::Invalid("the pinned allocation is retired".into()));
		}
		// SAFETY: CUDA owns a live allocation of exactly `len` bytes and `&mut`
		// excludes concurrent host access.
		Ok(unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) })
	}

	fn wait_pending(&self) -> Result<(), Error> {
		let pending = lock(&self.pending).clone();
		let Some(copy) = pending else {
			return Ok(());
		};
		let result = copy.complete();
		if let Err(error) = result {
			copy.fail();
			mem::forget(copy);
			return Err(error);
		}
		let mut slot = lock(&self.pending);
		if slot.as_ref().is_some_and(|current| Arc::ptr_eq(current, &copy)) {
			slot.take();
		}
		Ok(())
	}
}

impl Drop for Pinned {
	fn drop(&mut self) {
		if self.wait_pending().is_err() {
			return;
		}
		if self.retired.load(Ordering::Acquire) {
			return;
		}
		// Keep the context current before freeing host memory, and leak on a
		// failed bind rather than risking a driver call in the wrong context.
		if self.context.bind_to_thread().is_ok() {
			let _ = unsafe { result::free_host(self.ptr.as_ptr().cast()) };
		}
	}
}

/// Device memory that buffers use one after another, and encoders register.
struct Memory {
	address: u64,
	/// Releases the memory once this and every [`Share`] of it drop.
	owner: Arc<dyn Any + Send + Sync>,
	/// Whether the driver may access the memory forever, so nothing may touch it again.
	///
	/// This also identifies the memory, and expires with it: an encoder cannot tell from `owner`,
	/// which it and other encoders keep.
	retired: Arc<AtomicBool>,
}

impl Memory {
	fn new(address: u64, owner: impl Any + Send + Sync) -> Self {
		Self {
			address,
			owner: Arc::new(owner),
			retired: Arc::default(),
		}
	}

	fn allocate(device: &Arc<dyn Device>, len: usize) -> Result<Self, Error> {
		device.bind()?;
		// SAFETY: the context is current, and the allocation is freed once, on drop.
		let address = unsafe { device.alloc(len) }?;
		let device = device.clone();
		Ok(Self::new(address, Allocation { device, address }))
	}

	fn is_retired(&self) -> bool {
		// Relaxed, since writing or recycling the memory takes the buffer exclusively, which orders it
		// after any encode that borrowed the buffer.
		self.retired.load(Ordering::Relaxed)
	}
}

/// An encoder's hold on the memory of a [`Buffer`] it registered.
pub(crate) struct Share {
	_owner: Arc<dyn Any + Send + Sync>,
	retired: Weak<AtomicBool>,
}

impl Share {
	/// Whether `buffer` uses this memory.
	pub(crate) fn is_of(&self, buffer: &Buffer) -> bool {
		std::ptr::eq(self.retired.as_ptr(), Arc::as_ptr(&buffer.lease.memory().retired))
	}

	/// Whether no buffer uses this memory, or will again.
	pub(crate) fn is_expired(&self) -> bool {
		self.retired.strong_count() == 0
	}
}

/// Memory allocated elsewhere, for [`Buffer::from_raw`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Raw {
	/// The first luma byte, as a `CUdeviceptr`.
	pub address: u64,
	/// The picture size, both sides even. Chroma starts right after its `height` luma rows.
	pub size: Size,
	/// Bytes between the starts of adjacent rows, at least the width.
	pub pitch: u32,
}

impl Buffer {
	/// Allocate a buffer, with unspecified contents until something writes them.
	///
	/// # Errors
	///
	/// Returns [`Error::Invalid`] when a side of `size` is zero, odd, or too large, and
	/// [`Error::Call`] when the device is out of memory.
	pub fn new(cuda: &Arc<CudaContext>, size: Size) -> Result<Self, Error> {
		let device: Arc<dyn Device> = cuda.clone();
		let layout = Layout::new(size)?;
		let lease = Lease::new(Memory::allocate(&device, layout.len)?, Weak::new());
		Ok(Self::allocated(device, layout, lease))
	}

	/// Wrap memory allocated elsewhere, keeping `owner` until the buffer drops.
	///
	/// An encoder that read the buffer keeps `owner` too, until it next encodes after the buffer
	/// dropped, or drops itself. `owner` never drops if a copy or encode retires the buffer, or the driver
	/// fails to unregister the memory.
	///
	/// # Errors
	///
	/// Returns [`Error::Invalid`], dropping `owner`, for a null address, an odd or zero size, or a
	/// pitch below the width.
	///
	/// # Safety
	///
	/// `raw` must describe `pitch * height * 3 / 2` bytes of device memory in `cuda`'s context,
	/// readable and writable for as long as `owner` lives. Until the buffer drops, or ever if a
	/// copy or encode retires it, nothing else may write them, and anything that wrote them before must have
	/// finished: synchronize its stream.
	pub unsafe fn from_raw(
		cuda: &Arc<CudaContext>,
		raw: Raw,
		owner: impl Send + Sync + 'static,
	) -> Result<Self, Error> {
		raw.check()?;
		Ok(Self::external(cuda.clone(), raw, owner))
	}

	fn external(device: Arc<dyn Device>, raw: Raw, owner: impl Send + Sync + 'static) -> Self {
		Self {
			device,
			size: raw.size,
			pitch: raw.pitch,
			lease: Lease::new(Memory::new(raw.address, owner), Weak::new()),
			pending: Mutex::new(None),
			host_pending: Mutex::new(None),
		}
	}

	fn allocated(device: Arc<dyn Device>, layout: Layout, lease: Lease) -> Self {
		Self {
			device,
			size: layout.size,
			pitch: layout.pitch,
			lease,
			pending: Mutex::new(None),
			host_pending: Mutex::new(None),
		}
	}

	/// The picture size.
	#[must_use]
	pub fn size(&self) -> Size {
		self.size
	}

	/// Picture width in pixels.
	#[must_use]
	pub fn width(&self) -> u32 {
		self.size.width
	}

	/// Picture height in pixels, which is also the luma rows before the chroma plane.
	#[must_use]
	pub fn height(&self) -> u32 {
		self.size.height
	}

	/// Bytes between the starts of adjacent rows, in both planes.
	#[must_use]
	pub fn pitch(&self) -> u32 {
		self.pitch
	}

	/// The first luma byte as a `CUdeviceptr`, after any pending NVDEC copy is ready.
	///
	/// The returned pointer remains valid until the buffer drops. Never touch the memory through it
	/// once a copy or encode retires the buffer.
	pub fn address(&self) -> Result<u64, Error> {
		self.wait_pending()?;
		self.wait_host_pending()?;
		self.check_usable()?;
		Ok(self.address_raw())
	}

	pub(crate) fn address_raw(&self) -> u64 {
		self.lease.memory().address
	}

	/// The CUDA ordinal of the device holding the memory.
	#[must_use]
	pub fn ordinal(&self) -> usize {
		self.device.ordinal()
	}

	/// Copy `src`'s picture into this buffer on the GPU, and wait for it.
	///
	/// # Errors
	///
	/// Returns [`Error::Invalid`] when the sizes or devices differ or either buffer is retired, and
	/// [`Error::Call`] when the copy fails, leaving the contents unspecified.
	pub fn copy_from(&mut self, src: &Self) -> Result<(), Error> {
		self.wait_stream(Stream::PER_THREAD)?;
		src.wait_stream(Stream::PER_THREAD)?;
		self.wait_host_pending()?;
		src.wait_host_pending()?;
		self.check_usable()?;
		src.check_usable()?;
		if self.size != src.size {
			return Err(Error::Invalid(format!(
				"copying a {} buffer into a {} one",
				src.size, self.size
			)));
		}
		if self.device.context() != src.device.context() {
			return Err(Error::Invalid("the buffers belong to different CUDA contexts".into()));
		}
		self.device.bind()?;
		// SAFETY: the context is current and the per-thread stream always exists. Both buffers are
		// live NV12 memory of this size at their pitches, and `&mut self` excludes other users.
		unsafe {
			self.enqueue(src.address_raw(), src.pitch, Stream::PER_THREAD)?;
			self.synchronize(Stream::PER_THREAD)
				.inspect_err(|_| src.retire_and_leak())
		}
	}

	/// Queue a copy of the NV12 picture at `src` into this buffer.
	///
	/// # Safety
	///
	/// The buffer's context must be current and own `stream`, and `src` must be readable device
	/// memory laid out like this buffer, but at `src_pitch`. On success keep both sides alive
	/// until [`Self::synchronize`] succeeds, even if it returns an error.
	pub(crate) unsafe fn enqueue(
		&mut self,
		src: u64,
		src_pitch: u32,
		stream: cudarc::driver::sys::CUstream,
	) -> Result<(), Error> {
		let copy = self.write(self.size.copy_of(src, src_pitch));
		// SAFETY: the caller vouches for both sides, the context, and the stream.
		unsafe { self.device.copy(&copy, stream) }
	}

	/// Wait for a queued copy. On failure retain this buffer's memory permanently.
	///
	/// # Safety
	///
	/// The buffer's context must be current and own `stream`. The caller must retain the
	/// other end of the copy on failure too.
	pub(crate) unsafe fn synchronize(&self, stream: cudarc::driver::sys::CUstream) -> Result<(), Error> {
		// SAFETY: the caller vouches for the context and stream.
		unsafe { self.device.synchronize(stream) }.inspect_err(|_| self.retire_and_leak())
	}

	/// Copy a picture from the CPU, given as [`download`](Self::download) returns one, and wait for
	/// it.
	///
	/// # Errors
	///
	/// Returns [`Error::Invalid`] unless `nv12` holds exactly the picture, or when the buffer is
	/// retired, and [`Error::Call`] when the copy fails, leaving the contents unspecified.
	pub fn upload(&mut self, nv12: &[u8]) -> Result<(), Error> {
		self.wait_stream(Stream::PER_THREAD)?;
		self.wait_host_pending()?;
		self.check_usable()?;
		let expected = self.packed_len();
		if nv12.len() != expected {
			return Err(Error::Invalid(format!(
				"{} bytes for a {} NV12 picture, which takes {expected}",
				nv12.len(),
				self.size
			)));
		}
		self.device.bind()?;
		let copy = CUDA_MEMCPY2D {
			srcMemoryType: CUmemorytype::CU_MEMORYTYPE_HOST,
			srcHost: nv12.as_ptr().cast(),
			..self.write(self.size.copy_of(0, self.width()))
		};
		// SAFETY: the context is current and the per-thread stream always exists. This buffer is
		// live NV12 memory and `nv12` holds every packed row. Should waiting fail, the driver still
		// never reads `nv12` once it is freed: it stages pageable memory before the copy returns
		// (CUDA's "API synchronization behavior"), and only the driver itself frees pinned memory.
		unsafe {
			self.device.copy(&copy, Stream::PER_THREAD)?;
			self.synchronize(Stream::PER_THREAD)
		}
	}

	/// Queue a copy from a page-locked NV12 staging allocation into this buffer.
	///
	/// The transfer completes lazily when the buffer or staging allocation is reused, dropped, or
	/// read through [`Pinned::as_slice`].
	pub fn upload_pinned(&mut self, host: &Pinned) -> Result<(), Error> {
		self.wait_stream(Stream::PER_THREAD)?;
		self.check_usable()?;
		self.check_pinned(host)?;
		self.device.bind()?;
		let copy = CUDA_MEMCPY2D {
			srcMemoryType: CUmemorytype::CU_MEMORYTYPE_HOST,
			srcHost: host.ptr.as_ptr().cast(),
			..self.write(self.size.copy_of(0, self.width()))
		};
		self.queue_host_copy(host, copy)
	}

	/// Copy the picture to the CPU as tightly packed NV12: `width * height` luma bytes, then half
	/// as many of interleaved chroma. The destination is reused across calls.
	///
	/// # Errors
	///
	/// Returns [`Error::Invalid`] when the buffer is retired, and [`Error::Call`] when the copy fails.
	pub fn download(&self, host: &mut Vec<u8>) -> Result<(), Error> {
		self.wait_pending()?;
		self.wait_host_pending()?;
		self.check_usable()?;
		self.device.bind()?;
		// Allocations never exceed `isize`, and a packed picture is no larger than its buffer.
		let len = self.packed_len();
		host.clear();
		host.reserve(len);
		let copy = CUDA_MEMCPY2D {
			dstMemoryType: CUmemorytype::CU_MEMORYTYPE_HOST,
			dstHost: host.spare_capacity_mut().as_mut_ptr().cast(),
			dstPitch: self.width() as usize,
			..self.size.copy_of(self.address_raw(), self.pitch)
		};
		// SAFETY: the context is current and the per-thread stream always exists. This buffer is
		// live NV12 memory and `host` holds every packed row. After a failure the
		// copy may still be running, so retire the device allocation. The caller
		// retains ownership of `host` and may choose when to retry it.
		unsafe {
			if let Err(error) = self.device.copy(&copy, Stream::PER_THREAD) {
				host.clear();
				return Err(error);
			}
			if let Err(error) = self.synchronize(Stream::PER_THREAD) {
				let leaked = mem::take(host);
				mem::forget(leaked);
				return Err(error);
			}
			// SAFETY: CUDA initialized every byte of the packed picture.
			host.set_len(len);
		}
		Ok(())
	}

	/// Queue a copy of this buffer into a page-locked NV12 staging allocation.
	///
	/// The transfer completes lazily when the buffer or staging allocation is reused, dropped, or
	/// read through [`Pinned::as_slice`].
	pub fn download_pinned(&self, host: &mut Pinned) -> Result<(), Error> {
		self.wait_stream(Stream::PER_THREAD)?;
		self.check_usable()?;
		self.check_pinned(host)?;
		self.device.bind()?;
		let copy = CUDA_MEMCPY2D {
			dstMemoryType: CUmemorytype::CU_MEMORYTYPE_HOST,
			dstHost: host.ptr.as_ptr().cast(),
			dstPitch: self.width() as usize,
			..self.size.copy_of(self.address_raw(), self.pitch)
		};
		self.queue_host_copy(host, copy)
	}

	fn queue_host_copy(&self, host: &Pinned, copy: CUDA_MEMCPY2D) -> Result<(), Error> {
		// Keep both endpoint locks through completion of the old transfer and installation of the
		// new guard. Without this, two callers can each pass their old-transfer wait and then one
		// overwrite the other's event, allowing a buffer or host allocation to be reused too early.
		let mut buffer_slot = lock(&self.host_pending);
		let mut host_slot = lock(&host.pending);
		for slot in [&mut *buffer_slot, &mut *host_slot] {
			if let Some(copy) = slot.as_ref() {
				if let Err(error) = copy.complete() {
					copy.fail();
					self.retire_and_leak();
					host.retire();
					mem::forget(copy.clone());
					return Err(error);
				}
			}
		}
		buffer_slot.take();
		host_slot.take();
		self.check_usable()?;
		self.check_pinned(host)?;
		// SAFETY: the context and per-thread stream are current, and both allocations remain live
		// through the completion guard installed below.
		unsafe {
			if let Err(error) = self.device.copy(&copy, Stream::PER_THREAD) {
				self.retire_and_leak();
				host.retire();
				return Err(error);
			}
			let event = match self.device.create_event() {
				Ok(event) => event,
				Err(error) => {
					self.retire_and_leak();
					host.retire();
					return Err(error);
				}
			};
			if let Err(error) = self.device.record_event(event, Stream::PER_THREAD) {
				self.device.destroy_event(event);
				self.retire_and_leak();
				host.retire();
				return Err(error);
			}
			let pending = PendingHostCopy::new(
				self.device.clone(),
				event,
				self.lease.memory().owner.clone(),
				self.lease.memory().retired.clone(),
				host.retired.clone(),
			);
			*lock(&self.host_pending) = Some(pending.clone());
			*lock(&host.pending) = Some(pending);
		}
		Ok(())
	}

	/// `copy`, aimed at this buffer.
	fn write(&self, copy: CUDA_MEMCPY2D) -> CUDA_MEMCPY2D {
		CUDA_MEMCPY2D {
			dstMemoryType: CUmemorytype::CU_MEMORYTYPE_DEVICE,
			dstDevice: self.address_raw(),
			dstPitch: self.pitch as usize,
			..copy
		}
	}

	/// The picture's bytes without any padding, which fit the memory and so `isize`.
	fn packed_len(&self) -> usize {
		self.size.width as usize * self.size.rows()
	}

	/// Keep the memory after the buffer drops, for as long as an encoder has it registered.
	pub(crate) fn share(&self) -> Share {
		let memory = self.lease.memory();
		Share {
			_owner: memory.owner.clone(),
			retired: Arc::downgrade(&memory.retired),
		}
	}

	/// Keep everything off the memory for good, since the driver may still access it.
	pub(crate) fn retire(&self) {
		self.lease.memory().retired.store(true, Ordering::Relaxed);
	}

	/// Retirement prevents reuse, but the last owner would still free the memory mid-copy.
	pub(crate) fn retire_and_leak(&self) {
		self.retire();
		mem::forget(self.lease.memory().owner.clone());
	}

	/// Refuse a retired buffer.
	pub(crate) fn check_usable(&self) -> Result<(), Error> {
		if self.lease.memory().is_retired() {
			return Err(Error::Invalid(
				"the buffer is retired: the driver may still access it".into(),
			));
		}
		Ok(())
	}

	/// Wait for an NVDEC copy that owns a mapped output surface. The first
	/// failed wait retires this buffer and leaks the pending owner because the
	/// CUDA driver may still be writing both allocations.
	pub(crate) fn wait_pending(&self) -> Result<(), Error> {
		let mut pending = lock(&self.pending);
		if let Some(copy) = pending.take() {
			if let Err(error) = copy.complete() {
				copy.fail();
				self.retire_and_leak();
				mem::forget(copy);
				return Err(error);
			}
		}
		drop(pending);
		self.wait_host_pending()
	}

	fn wait_host_pending(&self) -> Result<(), Error> {
		let pending = lock(&self.host_pending).clone();
		let Some(copy) = pending else {
			return Ok(());
		};
		let result = copy.complete();
		if let Err(error) = result {
			copy.fail();
			self.retire_and_leak();
			mem::forget(copy);
			return Err(error);
		}
		let mut slot = lock(&self.host_pending);
		if slot.as_ref().is_some_and(|current| Arc::ptr_eq(current, &copy)) {
			slot.take();
		}
		Ok(())
	}

	/// Queue a wait for this buffer's NVDEC copy on a CUDA stream without blocking the host.
	///
	/// The caller must keep the buffer alive until that stream reaches the wait. Operations that
	/// expose CPU-visible bytes still use [`Self::wait_pending`] and synchronize on the host.
	pub(crate) fn wait_stream(&self, stream: cudarc::driver::sys::CUstream) -> Result<(), Error> {
		let pending = lock(&self.pending).clone();
		if let Some(copy) = pending {
			if let Err(error) = copy.wait_stream(stream) {
				self.retire_and_leak();
				return Err(error);
			}
		}
		let pending = lock(&self.host_pending).clone();
		if let Some(copy) = pending {
			if let Err(error) = copy.wait_stream(stream) {
				copy.fail();
				self.retire_and_leak();
				return Err(error);
			}
		}
		Ok(())
	}

	/// Attach a recorded copy event and its mapped NVDEC surface to this buffer.
	///
	/// # Safety
	/// `event` and `surface` are live handles in `device`'s current context.
	pub(crate) unsafe fn set_pending(&self, copy: Arc<PendingCopy>) {
		*lock(&self.pending) = Some(copy);
	}

	/// The `CUcontext` the memory belongs to.
	pub(crate) fn context(&self) -> cudarc::driver::sys::CUcontext {
		self.device.context()
	}

	fn check_pinned(&self, host: &Pinned) -> Result<(), Error> {
		if host.retired.load(Ordering::Acquire) {
			return Err(Error::Invalid("the pinned allocation is retired".into()));
		}
		if host.context.cu_ctx() != self.context() {
			return Err(Error::Invalid(
				"the pinned allocation belongs to another CUDA context".into(),
			));
		}
		if host.len != self.packed_len() {
			return Err(Error::Invalid(format!(
				"{} bytes for a {} NV12 picture, which takes {}",
				host.len,
				self.size,
				self.packed_len()
			)));
		}
		Ok(())
	}
}

impl PendingHostCopy {
	fn new(
		device: Arc<dyn Device>,
		event: CUevent,
		owner: Arc<dyn Any + Send + Sync>,
		buffer_retired: Arc<AtomicBool>,
		host_retired: Arc<AtomicBool>,
	) -> Arc<Self> {
		Arc::new(Self {
			device,
			event: Mutex::new(Some(event)),
			owner: Mutex::new(Some(owner)),
			buffer_retired,
			host_retired,
			failed: AtomicBool::new(false),
		})
	}

	fn complete(&self) -> Result<(), Error> {
		if self.failed.load(Ordering::Acquire) {
			return Err(Error::Invalid("an earlier pinned transfer failed".into()));
		}
		let mut event = lock(&self.event);
		let Some(raw) = *event else {
			return Ok(());
		};
		self.device.bind()?;
		// SAFETY: this event belongs to the current context.
		unsafe { self.device.synchronize_event(raw) }?;
		// SAFETY: the event is complete and no longer referenced.
		unsafe { self.device.destroy_event(raw) };
		*event = None;
		drop(lock(&self.owner).take());
		Ok(())
	}

	fn wait_stream(&self, stream: cudarc::driver::sys::CUstream) -> Result<(), Error> {
		if self.failed.load(Ordering::Acquire) {
			return Err(Error::Invalid("an earlier pinned transfer failed".into()));
		}
		let event = lock(&self.event);
		let Some(raw) = *event else {
			return Ok(());
		};
		self.device.bind()?;
		// SAFETY: this event belongs to the current context and remains live in the guard.
		if let Err(error) = unsafe { self.device.wait_event(raw, stream) } {
			self.fail();
			return Err(error);
		}
		Ok(())
	}

	fn fail(&self) {
		if !self.failed.swap(true, Ordering::AcqRel) {
			self.buffer_retired.store(true, Ordering::Release);
			self.host_retired.store(true, Ordering::Release);
			if let Some(owner) = lock(&self.owner).take() {
				// The driver may still access the device allocation.
				mem::forget(owner);
			}
		}
	}
}

impl Drop for PendingHostCopy {
	fn drop(&mut self) {
		if self.complete().is_err() {
			self.fail();
			let _ = lock(&self.event).take();
		}
	}
}

impl Drop for Buffer {
	fn drop(&mut self) {
		let copy = lock(&self.pending).take();
		if let Some(copy) = copy {
			if copy.complete().is_err() {
				copy.fail();
				self.retire_and_leak();
				mem::forget(copy);
			}
		}
		let copy = lock(&self.host_pending).take();
		if let Some(copy) = copy {
			if copy.complete().is_err() {
				copy.fail();
				self.retire_and_leak();
				mem::forget(copy);
			}
		}
	}
}

impl fmt::Debug for Buffer {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Buffer")
			.field("size", &self.size)
			.field("pitch", &self.pitch)
			.field("ordinal", &self.ordinal())
			.finish_non_exhaustive()
	}
}

impl Raw {
	fn check(&self) -> Result<(), Error> {
		self.size.check_nv12()?;
		if self.address == 0 {
			return Err(Error::Invalid("the memory's address is null".into()));
		}
		if self.pitch < self.size.width {
			return Err(Error::Invalid(format!(
				"pitch {} is below the {} picture's width",
				self.pitch, self.size
			)));
		}
		nv12_len(self.size, self.pitch).map(drop)
	}
}

impl Size {
	/// Rows of both NV12 planes.
	fn rows(self) -> usize {
		self.height as usize + self.height as usize / 2
	}

	/// The source half of a copy of every row of both planes, which the caller aims somewhere.
	fn copy_of(self, src: u64, pitch: u32) -> CUDA_MEMCPY2D {
		CUDA_MEMCPY2D {
			srcXInBytes: 0,
			srcY: 0,
			srcMemoryType: CUmemorytype::CU_MEMORYTYPE_DEVICE,
			srcHost: std::ptr::null(),
			srcDevice: src,
			srcArray: std::ptr::null_mut(),
			srcPitch: pitch as usize,
			dstXInBytes: 0,
			dstY: 0,
			dstMemoryType: CUmemorytype::CU_MEMORYTYPE_DEVICE,
			dstHost: std::ptr::null_mut(),
			dstDevice: 0,
			dstArray: std::ptr::null_mut(),
			dstPitch: 0,
			WidthInBytes: self.width as usize,
			Height: self.rows(),
		}
	}
}

/// The bytes both NV12 planes occupy, refused rather than wrapped when no allocation could hold
/// them.
fn nv12_len(size: Size, pitch: u32) -> Result<usize, Error> {
	(pitch as usize)
		.checked_mul(size.rows())
		.filter(|len| isize::try_from(*len).is_ok())
		.ok_or_else(|| Error::Invalid(format!("a {size} NV12 picture at pitch {pitch} is too large")))
}

/// How this module lays out a picture it allocates.
#[derive(Debug, Clone, Copy)]
struct Layout {
	size: Size,
	pitch: u32,
	len: usize,
}

impl Layout {
	fn new(size: Size) -> Result<Self, Error> {
		size.check_nv12()?;
		let pitch = size
			.width
			.checked_next_multiple_of(PITCH_ALIGN)
			.ok_or_else(|| Error::Invalid(format!("{size} is too wide")))?;
		let len = nv12_len(size, pitch)?;
		Ok(Self { size, pitch, len })
	}
}

/// Device memory freed on drop.
struct Allocation {
	device: Arc<dyn Device>,
	address: u64,
}

impl Drop for Allocation {
	fn drop(&mut self) {
		// Without the context the memory cannot be freed, only leaked.
		if self.device.bind().is_ok() {
			// SAFETY: `address` came from `alloc` on this device and is freed once.
			unsafe { self.device.free(self.address) };
		}
	}
}

/// Recycled buffers of one size for a decoder's pictures.
///
/// `cuMemAlloc` and `cuMemFree` take a lock every process on the GPU shares, and `cuMemFree` waits
/// for the whole device, so neither belongs on the path of every picture. It keeps a bounded number
/// of returned buffers, so a burst of pictures does not pin its peak memory.
pub(crate) struct Buffers {
	device: Arc<dyn Device>,
	layout: Layout,
	free: Arc<FreeList>,
}

struct FreeList {
	memory: Mutex<Vec<Memory>>,
	/// The most buffers kept; one returned past it is freed.
	capacity: usize,
}

/// A [`Buffer`]'s use of memory, which returns to its [`Buffers`] while they last, unless retired.
struct Lease {
	/// Taken only on drop.
	memory: Option<Memory>,
	free: Weak<FreeList>,
}

impl Lease {
	fn new(memory: Memory, free: Weak<FreeList>) -> Self {
		Self {
			memory: Some(memory),
			free,
		}
	}

	fn memory(&self) -> &Memory {
		self.memory.as_ref().expect("taken only on drop")
	}
}

impl Buffers {
	/// An empty pool that keeps at most `capacity` returned buffers.
	pub(crate) fn new(device: &Arc<dyn Device>, size: Size, capacity: usize) -> Result<Self, Error> {
		Ok(Self {
			device: device.clone(),
			layout: Layout::new(size)?,
			free: Arc::new(FreeList {
				memory: Mutex::new(Vec::new()),
				capacity,
			}),
		})
	}

	pub(crate) fn size(&self) -> Size {
		self.layout.size
	}

	/// An empty pool of another size on the same device.
	pub(crate) fn resized(&self, size: Size) -> Result<Self, Error> {
		Self::new(&self.device, size, self.free.capacity)
	}

	/// A buffer with unspecified contents.
	pub(crate) fn alloc(&self) -> Result<Buffer, Error> {
		let recycled = lock(&self.free.memory).pop();
		let memory = match recycled {
			Some(memory) => memory,
			None => Memory::allocate(&self.device, self.layout.len)?,
		};
		let lease = Lease::new(memory, Arc::downgrade(&self.free));
		Ok(Buffer::allocated(self.device.clone(), self.layout, lease))
	}
}

impl Drop for Lease {
	fn drop(&mut self) {
		if let Some(free) = self.free.upgrade() {
			if let Some(memory) = self.memory.take().filter(|memory| !memory.is_retired()) {
				let mut free_memory = lock(&free.memory);
				if free_memory.len() < free.capacity {
					free_memory.push(memory);
				}
			}
		}
	}
}

/// Lock `mutex` even if a panicking thread held it: the data behind every one here stays whole.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
	mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod test;
