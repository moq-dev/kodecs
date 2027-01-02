//! CUDA contexts and the NV12 [`Buffer`]s NVDEC decodes into and NVENC reads.

use std::{
	any::Any,
	fmt, mem,
	ptr::NonNull,
	sync::{
		Arc, Mutex, OnceLock, Weak,
		atomic::{AtomicBool, Ordering},
	},
};

use cudarc::driver::{
	CudaContext,
	sys::{CUDA_MEMCPY2D, CUmemorytype, CUresult, CUstream},
};

use crate::LoadError;

/// A status code returned by a CUDA or NVDEC entry point.
///
/// Use [`CUresult::try_from`] to convert it to a known CUDA status.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status(
	/// The numeric code returned by the driver.
	pub u32,
);

impl core::fmt::Display for Status {
	fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
		match CUresult::try_from(*self) {
			Ok(result) => write!(f, "{result:?}"),
			Err(unknown) => unknown.fmt(f),
		}
	}
}

/// A driver status code that has no corresponding [`CUresult`] variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("unknown driver status {0}")]
pub struct UnknownStatus(
	/// The numeric code returned by the driver.
	pub u32,
);

impl TryFrom<Status> for CUresult {
	type Error = UnknownStatus;

	fn try_from(status: Status) -> Result<Self, Self::Error> {
		macro_rules! known_statuses {
			($($name:ident),+ $(,)?) => {{
				$(const $name: u32 = CUresult::$name as u32;)+
				match status.0 {
					$($name => Ok(CUresult::$name),)+
					code => Err(UnknownStatus(code)),
				}
			}};
		}

		// Match the cudarc driver bindings for CUDA 12.2, selected in Cargo.toml.
		known_statuses!(
			CUDA_SUCCESS,
			CUDA_ERROR_INVALID_VALUE,
			CUDA_ERROR_OUT_OF_MEMORY,
			CUDA_ERROR_NOT_INITIALIZED,
			CUDA_ERROR_DEINITIALIZED,
			CUDA_ERROR_PROFILER_DISABLED,
			CUDA_ERROR_PROFILER_NOT_INITIALIZED,
			CUDA_ERROR_PROFILER_ALREADY_STARTED,
			CUDA_ERROR_PROFILER_ALREADY_STOPPED,
			CUDA_ERROR_STUB_LIBRARY,
			CUDA_ERROR_DEVICE_UNAVAILABLE,
			CUDA_ERROR_NO_DEVICE,
			CUDA_ERROR_INVALID_DEVICE,
			CUDA_ERROR_DEVICE_NOT_LICENSED,
			CUDA_ERROR_INVALID_IMAGE,
			CUDA_ERROR_INVALID_CONTEXT,
			CUDA_ERROR_CONTEXT_ALREADY_CURRENT,
			CUDA_ERROR_MAP_FAILED,
			CUDA_ERROR_UNMAP_FAILED,
			CUDA_ERROR_ARRAY_IS_MAPPED,
			CUDA_ERROR_ALREADY_MAPPED,
			CUDA_ERROR_NO_BINARY_FOR_GPU,
			CUDA_ERROR_ALREADY_ACQUIRED,
			CUDA_ERROR_NOT_MAPPED,
			CUDA_ERROR_NOT_MAPPED_AS_ARRAY,
			CUDA_ERROR_NOT_MAPPED_AS_POINTER,
			CUDA_ERROR_ECC_UNCORRECTABLE,
			CUDA_ERROR_UNSUPPORTED_LIMIT,
			CUDA_ERROR_CONTEXT_ALREADY_IN_USE,
			CUDA_ERROR_PEER_ACCESS_UNSUPPORTED,
			CUDA_ERROR_INVALID_PTX,
			CUDA_ERROR_INVALID_GRAPHICS_CONTEXT,
			CUDA_ERROR_NVLINK_UNCORRECTABLE,
			CUDA_ERROR_JIT_COMPILER_NOT_FOUND,
			CUDA_ERROR_UNSUPPORTED_PTX_VERSION,
			CUDA_ERROR_JIT_COMPILATION_DISABLED,
			CUDA_ERROR_UNSUPPORTED_EXEC_AFFINITY,
			CUDA_ERROR_UNSUPPORTED_DEVSIDE_SYNC,
			CUDA_ERROR_INVALID_SOURCE,
			CUDA_ERROR_FILE_NOT_FOUND,
			CUDA_ERROR_SHARED_OBJECT_SYMBOL_NOT_FOUND,
			CUDA_ERROR_SHARED_OBJECT_INIT_FAILED,
			CUDA_ERROR_OPERATING_SYSTEM,
			CUDA_ERROR_INVALID_HANDLE,
			CUDA_ERROR_ILLEGAL_STATE,
			CUDA_ERROR_NOT_FOUND,
			CUDA_ERROR_NOT_READY,
			CUDA_ERROR_ILLEGAL_ADDRESS,
			CUDA_ERROR_LAUNCH_OUT_OF_RESOURCES,
			CUDA_ERROR_LAUNCH_TIMEOUT,
			CUDA_ERROR_LAUNCH_INCOMPATIBLE_TEXTURING,
			CUDA_ERROR_PEER_ACCESS_ALREADY_ENABLED,
			CUDA_ERROR_PEER_ACCESS_NOT_ENABLED,
			CUDA_ERROR_PRIMARY_CONTEXT_ACTIVE,
			CUDA_ERROR_CONTEXT_IS_DESTROYED,
			CUDA_ERROR_ASSERT,
			CUDA_ERROR_TOO_MANY_PEERS,
			CUDA_ERROR_HOST_MEMORY_ALREADY_REGISTERED,
			CUDA_ERROR_HOST_MEMORY_NOT_REGISTERED,
			CUDA_ERROR_HARDWARE_STACK_ERROR,
			CUDA_ERROR_ILLEGAL_INSTRUCTION,
			CUDA_ERROR_MISALIGNED_ADDRESS,
			CUDA_ERROR_INVALID_ADDRESS_SPACE,
			CUDA_ERROR_INVALID_PC,
			CUDA_ERROR_LAUNCH_FAILED,
			CUDA_ERROR_COOPERATIVE_LAUNCH_TOO_LARGE,
			CUDA_ERROR_NOT_PERMITTED,
			CUDA_ERROR_NOT_SUPPORTED,
			CUDA_ERROR_SYSTEM_NOT_READY,
			CUDA_ERROR_SYSTEM_DRIVER_MISMATCH,
			CUDA_ERROR_COMPAT_NOT_SUPPORTED_ON_DEVICE,
			CUDA_ERROR_MPS_CONNECTION_FAILED,
			CUDA_ERROR_MPS_RPC_FAILURE,
			CUDA_ERROR_MPS_SERVER_NOT_READY,
			CUDA_ERROR_MPS_MAX_CLIENTS_REACHED,
			CUDA_ERROR_MPS_MAX_CONNECTIONS_REACHED,
			CUDA_ERROR_MPS_CLIENT_TERMINATED,
			CUDA_ERROR_CDP_NOT_SUPPORTED,
			CUDA_ERROR_CDP_VERSION_MISMATCH,
			CUDA_ERROR_STREAM_CAPTURE_UNSUPPORTED,
			CUDA_ERROR_STREAM_CAPTURE_INVALIDATED,
			CUDA_ERROR_STREAM_CAPTURE_MERGE,
			CUDA_ERROR_STREAM_CAPTURE_UNMATCHED,
			CUDA_ERROR_STREAM_CAPTURE_UNJOINED,
			CUDA_ERROR_STREAM_CAPTURE_ISOLATION,
			CUDA_ERROR_STREAM_CAPTURE_IMPLICIT,
			CUDA_ERROR_CAPTURED_EVENT,
			CUDA_ERROR_STREAM_CAPTURE_WRONG_THREAD,
			CUDA_ERROR_TIMEOUT,
			CUDA_ERROR_GRAPH_EXEC_UPDATE_FAILURE,
			CUDA_ERROR_EXTERNAL_DEVICE,
			CUDA_ERROR_INVALID_CLUSTER_SIZE,
			CUDA_ERROR_UNKNOWN,
		)
	}
}

mod device;
#[cfg(any(test, feature = "fuzz"))]
#[cfg_attr(
	not(test),
	expect(dead_code, reason = "only the unit tests script or inspect all of it")
)]
pub(crate) mod mock;

pub(crate) use device::{Device, Event, Stream};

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

/// NV12 device memory: [`height`](Self::height) luma rows, then half as many rows of interleaved
/// chroma, all [`pitch`](Self::pitch) bytes apart.
///
/// It is plain `cuMemAlloc` memory, since NVENC refuses to register stream-ordered pool memory.
/// [`Encoder::submit`](crate::encode::Encoder::submit) reads it without a copy. It can be used and
/// dropped on any thread.
///
/// The copy that fills a decoder's picture, and those [`upload_pinned`](Self::upload_pinned) and
/// [`download_pinned`](Self::download_pinned) queue, may still run when the buffer reaches the caller.
/// Everything that uses the buffer waits for them, or makes the GPU wait, so one that fails is only
/// reported then.
///
/// If waiting for a copy fails, it retires both ends of the copy. An encode that fails with
/// [`encode::Error::Ended`](crate::encode::Error::Ended) after taking the buffer also retires it. The
/// driver may still access retired memory, so it is never freed or reused and copying or encoding a
/// retired buffer returns an error.
pub struct Buffer {
	device: Arc<dyn Device>,
	size: Size,
	pitch: u32,
	lease: Lease,
	/// The copy from NVDEC that fills this buffer.
	pending: Mutex<Option<Arc<PendingCopy>>>,
	/// The last copy to or from a [`Pinned`].
	host_pending: Mutex<Option<Arc<PendingCopy>>>,
}

/// A queued copy, which keeps what it uses until it is done.
///
/// Each end of the copy shares it, and whoever needs an end first waits for all of them.
pub(crate) struct PendingCopy(Mutex<CopyState>);

struct CopyState {
	/// Recorded after the copy, and gone once the copy is done.
	event: Option<EventLease>,
	/// The memory at each end that needs releasing, or leaking if waiting fails.
	held: Option<Box<dyn Any + Send>>,
	/// Whether each end is retired, as [`Memory::retired`] and [`Pinned::retired`] are.
	retired: Vec<Arc<AtomicBool>>,
	failed: bool,
}

impl PendingCopy {
	/// Record the copy, which was just queued on `stream`.
	///
	/// # Safety
	///
	/// As [`Event::record`].
	pub(crate) unsafe fn record(&self, stream: CUstream) -> Result<(), Error> {
		// SAFETY: the caller vouches for the stream.
		self.with_event(&mut lock(&self.0), |event| unsafe { event.record(stream) })
	}

	/// Wait for the copy, and release what it used.
	pub(crate) fn complete(&self) -> Result<(), Error> {
		let mut state = lock(&self.0);
		self.with_event(&mut state, EventLease::synchronize)?;
		state.event = None;
		state.held = None;
		state.retired.clear();
		Ok(())
	}

	/// Make everything queued on `stream` from here on wait for the copy, without waiting here.
	fn order(&self, stream: CUstream) -> Result<(), Error> {
		self.with_event(&mut lock(&self.0), |event| event.order(stream))
	}

	/// Run `call` on the event of a copy that is not done.
	///
	/// A failure is final, since the driver may go on using both ends: they are retired and leaked
	/// before the lock lets another thread wait again, which could succeed and release them.
	fn with_event(
		&self,
		state: &mut CopyState,
		call: impl FnOnce(&mut EventLease) -> Result<(), Error>,
	) -> Result<(), Error> {
		if state.failed {
			return Err(Error::Invalid(
				"an earlier wait for this copy failed: the driver may still run it".into(),
			));
		}
		let Some(event) = &mut state.event else {
			return Ok(());
		};
		call(event).inspect_err(|_| {
			state.failed = true;
			mem::forget(state.held.take());
			for retired in state.retired.drain(..) {
				retired.store(true, Ordering::Release);
			}
		})
	}
}

impl Drop for PendingCopy {
	fn drop(&mut self) {
		// A failure leaks what the driver may still use.
		let _ = self.complete();
	}
}

/// Wait for the copy in `slot`, if any, and forget it.
fn finish(slot: &Mutex<Option<Arc<PendingCopy>>>) -> Result<(), Error> {
	let mut slot = lock(slot);
	if let Some(copy) = &*slot {
		copy.complete()?;
	}
	*slot = None;
	Ok(())
}

/// Page-locked host memory for a packed NV12 picture.
///
/// The driver copies it directly, where it stages a plain slice first, and
/// [`Buffer::upload_pinned`] and [`Buffer::download_pinned`] return without waiting. Allocating it is
/// slow, so reuse a few.
///
/// A copy that fails retires it, like a [`Buffer`]. The driver may still access the memory, so it is
/// never freed, and using it again returns an error.
pub struct Pinned {
	device: Arc<dyn Device>,
	size: Size,
	address: NonNull<u8>,
	len: usize,
	retired: Arc<AtomicBool>,
	/// The last copy to or from a [`Buffer`].
	pending: Mutex<Option<Arc<PendingCopy>>>,
}

// SAFETY: it owns the allocation, which any thread may use, and `&self` only reads it.
unsafe impl Send for Pinned {}
// SAFETY: as above.
unsafe impl Sync for Pinned {}

impl Pinned {
	/// Allocate zeroed page-locked memory for a packed NV12 picture of `size`.
	///
	/// # Errors
	///
	/// Returns [`Error::Invalid`] when `size` is not an even, nonzero NV12 size or cannot fit in
	/// an allocation, and [`Error::Call`] when the driver refuses.
	pub fn new(cuda: &Arc<CudaContext>, size: Size) -> Result<Self, Error> {
		Self::with_device(cuda.clone(), size)
	}

	pub(crate) fn with_device(device: Arc<dyn Device>, size: Size) -> Result<Self, Error> {
		let len = Layout::at(size, Some(size.width))?.len;
		device.bind()?;
		// SAFETY: the context is current, and the allocation is freed once, on drop.
		let address = unsafe { device.alloc_host(len) }?;
		// SAFETY: the driver just allocated `len` bytes, whose contents are unspecified.
		unsafe { address.write_bytes(0, len) };
		Ok(Self {
			device,
			size,
			address,
			len,
			retired: Arc::default(),
			pending: Mutex::new(None),
		})
	}

	/// The NV12 picture size this allocation was made for.
	#[must_use]
	pub const fn size(&self) -> Size {
		self.size
	}

	/// The bytes, once any queued copy is done.
	///
	/// # Errors
	///
	/// Returns [`Error::Call`] when that copy fails, and [`Error::Invalid`] ever after.
	pub fn as_slice(&self) -> Result<&[u8], Error> {
		self.wait()?;
		// SAFETY: the allocation holds `len` initialized bytes, and no copy writes them: one into them
		// takes `&mut self`.
		Ok(unsafe { std::slice::from_raw_parts(self.address.as_ptr(), self.len) })
	}

	/// The bytes, to write, once any queued copy is done.
	///
	/// # Errors
	///
	/// As [`as_slice`](Self::as_slice).
	pub fn as_mut_slice(&mut self) -> Result<&mut [u8], Error> {
		self.wait()?;
		// SAFETY: the allocation holds `len` initialized bytes, no copy uses them, and `&mut self`
		// excludes any other user.
		Ok(unsafe { std::slice::from_raw_parts_mut(self.address.as_ptr(), self.len) })
	}

	fn wait(&self) -> Result<(), Error> {
		finish(&self.pending)?;
		self.check_usable()
	}

	fn check_usable(&self) -> Result<(), Error> {
		match self.retired.load(Ordering::Acquire) {
			true => Err(Error::Invalid(
				"the pinned memory is retired: the driver may still access it".into(),
			)),
			false => Ok(()),
		}
	}
}

impl Drop for Pinned {
	fn drop(&mut self) {
		if self.wait().is_ok() && self.device.bind().is_ok() {
			// SAFETY: the context is current, no copy uses the allocation, and it is freed once.
			unsafe { self.device.free_host(self.address, self.len) };
		}
	}
}

impl fmt::Debug for Pinned {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Pinned")
			.field("size", &self.size)
			.finish_non_exhaustive()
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
		if address == 0 {
			return Err(Error::Invalid("CUDA returned a null device pointer".into()));
		}
		if address.checked_add(len as u64 - 1).is_none() {
			// SAFETY: return the allocation before exposing its invalid byte range.
			unsafe { device.free(address) };
			return Err(Error::Invalid("NV12 device address range wraps".into()));
		}
		let device = device.clone();
		Ok(Self::new(address, Allocation { device, address }))
	}

	fn is_retired(&self) -> bool {
		self.retired.load(Ordering::Acquire)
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

	/// The first luma byte as a `CUdeviceptr`, once any queued copy is done.
	///
	/// It lasts until the buffer drops. Never touch the memory through it once a copy or encode
	/// retires the buffer.
	///
	/// # Errors
	///
	/// Returns [`Error::Call`] when the queued copy fails, and [`Error::Invalid`] when the buffer is
	/// retired.
	pub fn address(&self) -> Result<u64, Error> {
		self.wait_pending()?;
		Ok(self.address_raw())
	}

	/// [`address`](Self::address), for the GPU to use after the queued copies.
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
		self.wait_pending()?;
		src.wait_pending()?;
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
	pub(crate) unsafe fn enqueue(&mut self, src: u64, src_pitch: u32, stream: CUstream) -> Result<(), Error> {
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
	pub(crate) unsafe fn synchronize(&self, stream: CUstream) -> Result<(), Error> {
		// SAFETY: the caller vouches for the context and stream.
		unsafe { self.device.synchronize(stream) }.inspect_err(|_| self.retire_and_leak())
	}

	/// Copy a picture from the CPU, given as [`download`](Self::download) returns one, and wait for
	/// it. Use [`upload_pinned`](Self::upload_pinned) to queue a transfer without waiting.
	///
	/// # Errors
	///
	/// Returns [`Error::Invalid`] unless `nv12` holds exactly the picture, or when the buffer is
	/// retired, and [`Error::Call`] when the copy fails, leaving the contents unspecified.
	pub fn upload(&mut self, nv12: &[u8]) -> Result<(), Error> {
		self.wait_pending()?;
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
		// SAFETY: the context is current, the destination holds the picture and nv12 covers every
		// row. CUDA's synchronous H2D copy completes pinned reads and stages pageable reads before
		// returning (https://docs.nvidia.com/cuda/cuda-driver-api/api-sync-behavior.html).
		// Only the destination may still be busy, so wait for it or retire and leak it on error.
		unsafe {
			self.device
				.copy_from_host(&copy)
				.inspect_err(|_| self.retire_and_leak())?;
			self.synchronize(Stream::DEFAULT)
		}
	}

	/// Queue a copy of the picture in `host`, laid out as [`download`](Self::download) returns one.
	///
	/// This waits for an earlier copy to or from `host`, or between this buffer and other pinned
	/// memory, but not for this one. Whatever uses either end next does.
	///
	/// # Errors
	///
	/// Returns [`Error::Invalid`] unless `host` holds exactly the picture and belongs to the same
	/// context, or when either end is retired, and [`Error::Call`] when an earlier copy fails or the
	/// driver refuses this one.
	pub fn upload_pinned(&mut self, host: &Pinned) -> Result<(), Error> {
		let copy = CUDA_MEMCPY2D {
			srcMemoryType: CUmemorytype::CU_MEMORYTYPE_HOST,
			srcHost: host.address.as_ptr().cast(),
			..self.write(self.size.copy_of(0, self.width()))
		};
		self.queue_host_copy(host, copy)
	}

	/// Copy the picture to the CPU as tightly packed NV12: `width * height` luma bytes, then half
	/// as many of interleaved chroma. This replaces what `host` holds, reusing its allocation.
	///
	/// # Errors
	///
	/// Returns [`Error::Invalid`] when the buffer is retired, and [`Error::Call`] when the copy, or an
	/// earlier one into the buffer, fails. Either way `host` is left empty.
	pub fn download(&self, host: &mut Vec<u8>) -> Result<(), Error> {
		host.clear();
		self.wait_pending()?;
		self.device.bind()?;
		// Allocations never exceed `isize`, and a packed picture is no larger than its buffer.
		let len = self.packed_len();
		host.reserve(len);
		let copy = CUDA_MEMCPY2D {
			dstMemoryType: CUmemorytype::CU_MEMORYTYPE_HOST,
			dstHost: host.spare_capacity_mut().as_mut_ptr().cast(),
			dstPitch: self.width() as usize,
			..self.size.copy_of(self.address_raw(), self.pitch)
		};
		// SAFETY: the context is current and the per-thread stream always exists. This buffer is
		// live NV12 memory and `host` has room for every packed row. Should waiting fail, the driver
		// may still write to `host`, so its allocation leaks. Otherwise it wrote every byte.
		unsafe {
			self.device.copy(&copy, Stream::PER_THREAD)?;
			self.synchronize(Stream::PER_THREAD)
				.inspect_err(|_| mem::forget(mem::take(host)))?;
			host.set_len(len);
		}
		Ok(())
	}

	/// Queue a copy of the picture into `host`, laid out as [`download`](Self::download) returns it.
	/// [`Pinned::as_slice`] waits for it.
	///
	/// This waits for an earlier copy to or from `host`, or between this buffer and other pinned
	/// memory, but not for this one.
	///
	/// # Errors
	///
	/// As [`upload_pinned`](Self::upload_pinned).
	pub fn download_pinned(&self, host: &mut Pinned) -> Result<(), Error> {
		let copy = CUDA_MEMCPY2D {
			dstMemoryType: CUmemorytype::CU_MEMORYTYPE_HOST,
			dstHost: host.address.as_ptr().cast(),
			dstPitch: self.width() as usize,
			..self.size.copy_of(self.address_raw(), self.pitch)
		};
		self.queue_host_copy(host, copy)
	}

	/// Queue `copy`, between this buffer and `host`.
	fn queue_host_copy(&self, host: &Pinned, copy: CUDA_MEMCPY2D) -> Result<(), Error> {
		self.check_pinned(host)?;
		self.wait_stream(Stream::PER_THREAD)?;
		// Both stay locked until they hold the new copy, so another thread sharing an end waits for it.
		let mut slots = [lock(&self.host_pending), lock(&host.pending)];
		for slot in &mut slots {
			if let Some(earlier) = slot.take() {
				earlier.complete()?;
			}
		}
		host.check_usable()?;
		self.check_usable()?;
		// Before the copy, so that nothing is running if this fails.
		let event = Event::new(&self.device)?;
		self.device.bind()?;
		// SAFETY: the context is current and the per-thread stream always exists. `check_pinned` found
		// both ends in this context and of the same size, and each now waits for the copy, or leaks,
		// before anything else uses or frees it.
		let queued = unsafe {
			self.device.copy(&copy, Stream::PER_THREAD)?;
			let queued = self.guard(event, (), Some(&host.retired));
			queued.record(Stream::PER_THREAD)?;
			queued
		};
		for slot in &mut slots {
			**slot = Some(queued.clone());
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
		self.lease.memory().retired.store(true, Ordering::Release);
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

	/// Guard a copy just queued to or from this buffer, which `event` will record, until it is done
	/// with `other` too.
	pub(crate) fn guard(
		&self,
		event: impl Into<EventLease>,
		other: impl Send + 'static,
		other_retired: Option<&Arc<AtomicBool>>,
	) -> Arc<PendingCopy> {
		let memory = self.lease.memory();
		Arc::new(PendingCopy(Mutex::new(CopyState {
			event: Some(event.into()),
			held: Some(Box::new((other, memory.owner.clone()))),
			retired: std::iter::once(&memory.retired).chain(other_retired).cloned().collect(),
			failed: false,
		})))
	}

	/// Make this buffer wait for the copy that fills it.
	pub(crate) fn set_pending(&mut self, copy: Arc<PendingCopy>) {
		*lock(&self.pending) = Some(copy);
	}

	/// Wait for every queued copy, and refuse a retired buffer.
	fn wait_pending(&self) -> Result<(), Error> {
		finish(&self.pending)?;
		finish(&self.host_pending)?;
		self.check_usable()
	}

	/// Make everything queued on `stream` from here on wait for every queued copy, without waiting
	/// here, and refuse a retired buffer.
	pub(crate) fn wait_stream(&self, stream: CUstream) -> Result<(), Error> {
		for slot in [&self.pending, &self.host_pending] {
			if let Some(copy) = &*lock(slot) {
				copy.order(stream)?;
			}
		}
		self.check_usable()
	}

	/// The `CUcontext` the memory belongs to.
	pub(crate) fn context(&self) -> cudarc::driver::sys::CUcontext {
		self.device.context()
	}

	fn check_pinned(&self, host: &Pinned) -> Result<(), Error> {
		if host.device.context() != self.context() {
			return Err(Error::Invalid(
				"the pinned memory belongs to another CUDA context".into(),
			));
		}
		if host.size != self.size {
			return Err(Error::Invalid(format!(
				"pinned memory is for {}, but this buffer is {}",
				host.size, self.size
			)));
		}
		Ok(())
	}
}

impl Drop for Buffer {
	fn drop(&mut self) {
		// Before the lease recycles the memory, which a failure keeps it from doing.
		let _ = self.wait_pending();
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
	pub(crate) fn check(&self) -> Result<(), Error> {
		if self.address == 0 {
			return Err(Error::Invalid("the memory's address is null".into()));
		}
		let layout = Layout::at(self.size, Some(self.pitch))?;
		if self.address.checked_add(layout.len as u64 - 1).is_none() {
			return Err(Error::Invalid("NV12 device address range wraps".into()));
		}
		Ok(())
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

/// How this module lays out a picture it allocates.
#[derive(Debug, Clone, Copy)]
struct Layout {
	size: Size,
	pitch: u32,
	len: usize,
}

impl Layout {
	fn new(size: Size) -> Result<Self, Error> {
		Self::at(size, None)
	}

	fn at(size: Size, supplied: Option<u32>) -> Result<Self, Error> {
		use crate::api::{LayoutError, layout};
		let (pitch, bytes) = layout(size.width, size.height, supplied, isize::MAX as u64).map_err(|error| {
			Error::Invalid(match error {
				LayoutError::Size => format!("{size} is not an even, nonzero NV12 size"),
				LayoutError::Pitch => format!("invalid NV12 pitch {supplied:?} for {size}"),
				LayoutError::Length => format!("a {size} NV12 picture at pitch {supplied:?} is too large"),
			})
		})?;
		Ok(Self {
			size,
			pitch,
			len: bytes as usize,
		})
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
		if let Some(free) = self.free.upgrade()
			&& let Some(memory) = self.memory.take().filter(|memory| !memory.is_retired())
		{
			let mut free_memory = lock(&free.memory);
			if free_memory.len() < free.capacity {
				free_memory.push(memory);
			}
		}
	}
}

/// Pre-allocated CUDA events recycled across one decoder's in-flight copy slots.
///
/// An event only returns to the pool after `cuEventSynchronize` succeeds (or if it was never
/// recorded), so a pooled event is never re-recorded while GPU work or a waiter still depends on
/// its previous recording.
pub(crate) struct EventPool {
	free: Arc<Mutex<Vec<Event>>>,
}

/// A CUDA event owned by one copy, returned to its [`EventPool`] on drop once idle.
pub(crate) struct EventLease {
	event: Option<Event>,
	free: Weak<Mutex<Vec<Event>>>,
	/// True once recorded on a stream and not yet synchronized.
	armed: bool,
}

impl EventPool {
	/// Pre-allocate `count` events on `device`.
	pub(crate) fn new(device: &Arc<dyn Device>, count: usize) -> Result<Self, Error> {
		let mut events = Vec::with_capacity(count);
		for _ in 0..count {
			events.push(Event::new(device)?);
		}
		Ok(Self {
			free: Arc::new(Mutex::new(events)),
		})
	}

	/// Borrow an idle event from the pool.
	///
	/// Callers must drain completed copies so at least one slot is free before taking.
	pub(crate) fn take(&self) -> EventLease {
		let event = lock(&self.free)
			.pop()
			.expect("event pool exhausted: in-flight copies exceeded queue depth");
		EventLease {
			event: Some(event),
			free: Arc::downgrade(&self.free),
			armed: false,
		}
	}
}

impl EventLease {
	/// An unpooled event, destroyed on drop.
	pub(crate) fn owned(event: Event) -> Self {
		Self {
			event: Some(event),
			free: Weak::new(),
			armed: false,
		}
	}

	/// Record the event on `stream`.
	///
	/// # Safety
	///
	/// `stream` must belong to the event's context.
	pub(crate) unsafe fn record(&mut self, stream: CUstream) -> Result<(), Error> {
		debug_assert!(!self.armed, "event recorded twice without synchronizing");
		let event = self.event.as_ref().expect("event taken only on drop");
		// SAFETY: caller vouches for `stream`.
		match unsafe { event.record(stream) } {
			Ok(()) => {
				self.armed = true;
				Ok(())
			}
			Err(error) => {
				// Detach from the pool: a failed record must never be recycled.
				self.free = Weak::new();
				Err(error)
			}
		}
	}

	/// Wait until the recorded work finishes, disarming the event for recycling.
	pub(crate) fn synchronize(&mut self) -> Result<(), Error> {
		debug_assert!(self.armed, "synchronized an unrecorded event");
		let event = self.event.as_ref().expect("event taken only on drop");
		match event.synchronize() {
			Ok(()) => {
				self.armed = false;
				Ok(())
			}
			Err(error) => {
				self.abandon(&error);
				Err(error)
			}
		}
	}

	/// Order `stream` after this recorded event.
	pub(crate) fn order(&mut self, stream: CUstream) -> Result<(), Error> {
		debug_assert!(self.armed, "ordered a stream after an unrecorded event");
		let event = self.event.as_ref().expect("event taken only on drop");
		event.order(stream).inspect_err(|error| self.abandon(error))
	}

	/// Never recycle an event after a driver error. If we could not even bind the context to
	/// synchronize it, leak the handle alongside the retired buffers rather than destroying an
	/// unsynchronized event.
	fn abandon(&mut self, error: &Error) {
		self.free = Weak::new();
		if matches!(
			error,
			Error::Call {
				call: "cuCtxSetCurrent" | "bind",
				..
			}
		) {
			mem::forget(self.event.take());
			self.armed = false;
		}
	}
}

impl From<Event> for EventLease {
	fn from(event: Event) -> Self {
		Self::owned(event)
	}
}

impl Drop for EventLease {
	fn drop(&mut self) {
		if let Some(event) = self.event.take()
			&& !self.armed
			&& let Some(free) = self.free.upgrade()
		{
			lock(&free).push(event);
		}
	}
}

/// Lock `mutex` even if a panicking thread held it: the data behind every one here stays whole.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
	mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod test;
