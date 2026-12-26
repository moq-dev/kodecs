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
	sys::{CUmemorytype, CUDA_MEMCPY2D},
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
		}
	}

	fn allocated(device: Arc<dyn Device>, layout: Layout, lease: Lease) -> Self {
		Self {
			device,
			size: layout.size,
			pitch: layout.pitch,
			lease,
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

	/// The first luma byte as a `CUdeviceptr`, valid until the buffer drops.
	///
	/// Finish writes through it, synchronizing their stream, before the buffer is used again. Never
	/// touch the memory through it once a copy or encode retires the buffer.
	#[must_use]
	pub fn address(&self) -> u64 {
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
			self.enqueue(src.address(), src.pitch, Stream::PER_THREAD)?;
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

	/// Copy the picture to the CPU as tightly packed NV12: `width * height` luma bytes, then half
	/// as many of interleaved chroma.
	///
	/// # Errors
	///
	/// Returns [`Error::Invalid`] when the buffer is retired, and [`Error::Call`] when the copy fails.
	pub fn download(&self) -> Result<Vec<u8>, Error> {
		self.check_usable()?;
		self.device.bind()?;
		// Allocations never exceed `isize`, and a packed picture is no larger than its buffer.
		let mut host = vec![0u8; self.packed_len()];
		let copy = CUDA_MEMCPY2D {
			dstMemoryType: CUmemorytype::CU_MEMORYTYPE_HOST,
			dstHost: host.as_mut_ptr().cast(),
			dstPitch: self.width() as usize,
			..self.size.copy_of(self.address(), self.pitch)
		};
		// SAFETY: the context is current and the per-thread stream always exists. This buffer is
		// live NV12 memory and `host` holds every packed row. After a failure the copy may still be
		// running, so `host` is leaked rather than freed under it.
		unsafe {
			self.device.copy(&copy, Stream::PER_THREAD)?;
			if let Err(error) = self.synchronize(Stream::PER_THREAD) {
				mem::forget(host);
				return Err(error);
			}
		}
		Ok(host)
	}

	/// `copy`, aimed at this buffer.
	fn write(&self, copy: CUDA_MEMCPY2D) -> CUDA_MEMCPY2D {
		CUDA_MEMCPY2D {
			dstMemoryType: CUmemorytype::CU_MEMORYTYPE_DEVICE,
			dstDevice: self.address(),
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
	fn retire_and_leak(&self) {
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

	/// The `CUcontext` the memory belongs to.
	pub(crate) fn context(&self) -> cudarc::driver::sys::CUcontext {
		self.device.context()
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
