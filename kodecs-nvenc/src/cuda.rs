//! CUDA contexts and the NV12 [`Buffer`]s NVDEC decodes into and NVENC reads.

use std::{
	any::Any,
	fmt,
	mem::ManuallyDrop,
	sync::{Arc, Mutex, OnceLock, Weak},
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
/// [`Session::register_buffer`](crate::Session::register_buffer) encodes from it without a copy.
/// It can be used and dropped on any thread.
pub struct Buffer {
	device: Arc<dyn Device>,
	address: u64,
	size: Size,
	pitch: u32,
	/// Releases the memory as it drops.
	_memory: Memory,
}

/// Who gets the memory once its [`Buffer`] drops; only their destructors matter.
#[expect(dead_code, reason = "held to be dropped with the buffer")]
enum Memory {
	Owned(Allocation),
	Pooled(Pooled),
	External(Box<dyn Any + Send + Sync>),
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
		let allocation = Allocation::new(&device, layout.len)?;
		Ok(Self::allocated(
			device,
			layout,
			allocation.address,
			Memory::Owned(allocation),
		))
	}

	/// Wrap memory allocated elsewhere, keeping `owner` until the buffer drops.
	///
	/// # Errors
	///
	/// Returns [`Error::Invalid`], dropping `owner`, for a null address, an odd or zero size, or a
	/// pitch below the width.
	///
	/// # Safety
	///
	/// `raw` must describe `pitch * height * 3 / 2` bytes of device memory in `cuda`'s context,
	/// readable and writable for as long as `owner` lives. Until the buffer drops, nothing else may
	/// write them, and anything that wrote them before must have finished: synchronize its stream.
	pub unsafe fn from_raw(
		cuda: &Arc<CudaContext>,
		raw: Raw,
		owner: impl Send + Sync + 'static,
	) -> Result<Self, Error> {
		raw.check()?;
		Ok(Self {
			device: cuda.clone(),
			address: raw.address,
			size: raw.size,
			pitch: raw.pitch,
			_memory: Memory::External(Box::new(owner)),
		})
	}

	fn allocated(device: Arc<dyn Device>, layout: Layout, address: u64, memory: Memory) -> Self {
		Self {
			device,
			address,
			size: layout.size,
			pitch: layout.pitch,
			_memory: memory,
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
	/// Finish writes through it, synchronizing their stream, before the buffer is used again.
	#[must_use]
	pub fn address(&self) -> u64 {
		self.address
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
	/// Returns [`Error::Invalid`] when the sizes or devices differ, and [`Error::Call`] when the
	/// copy fails, leaving the contents unspecified.
	pub fn copy_from(&mut self, src: &Self) -> Result<(), Error> {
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
		unsafe { self.fill(src.address, src.pitch, Stream::PER_THREAD) }
	}

	/// Copy the NV12 picture at `src` here on `stream`, and wait for it.
	///
	/// # Safety
	///
	/// The buffer's context must be current and own `stream`, and `src` must be readable device
	/// memory laid out like this buffer, but at `src_pitch`.
	pub(crate) unsafe fn fill(
		&mut self,
		src: u64,
		src_pitch: u32,
		stream: cudarc::driver::sys::CUstream,
	) -> Result<(), Error> {
		let copy = CUDA_MEMCPY2D {
			dstMemoryType: CUmemorytype::CU_MEMORYTYPE_DEVICE,
			dstDevice: self.address,
			dstPitch: self.pitch as usize,
			..self.size.copy_of(src, src_pitch)
		};
		// SAFETY: the caller vouches for `src`, the context, and the stream; this buffer is live
		// NV12 memory of the size copied.
		unsafe {
			self.device.copy(&copy, stream)?;
			self.device.synchronize(stream)
		}
	}

	/// Copy the picture to the CPU as tightly packed NV12: `width * height` luma bytes, then half
	/// as many of interleaved chroma.
	///
	/// # Errors
	///
	/// Returns [`Error::Call`] when the copy fails.
	pub fn download(&self) -> Result<Vec<u8>, Error> {
		self.device.bind()?;
		// Allocations never exceed `isize`, and a packed picture is no larger than its buffer.
		let mut host = ManuallyDrop::new(vec![0u8; self.width() as usize * self.rows()]);
		let copy = CUDA_MEMCPY2D {
			dstMemoryType: CUmemorytype::CU_MEMORYTYPE_HOST,
			dstHost: host.as_mut_ptr().cast(),
			dstPitch: self.width() as usize,
			..self.size.copy_of(self.address, self.pitch)
		};
		// SAFETY: the context is current and the per-thread stream always exists. This buffer is
		// live NV12 memory and `host` holds every packed row. After a failure the copy may still be
		// running, so `host` is leaked rather than freed under it.
		unsafe {
			self.device.copy(&copy, Stream::PER_THREAD)?;
			self.device.synchronize(Stream::PER_THREAD)?;
		}
		Ok(ManuallyDrop::into_inner(host))
	}

	/// Rows of both planes.
	fn rows(&self) -> usize {
		self.size.rows()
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

impl Allocation {
	fn new(device: &Arc<dyn Device>, len: usize) -> Result<Self, Error> {
		device.bind()?;
		// SAFETY: the context is current, and the allocation is freed once, on drop.
		let address = unsafe { device.alloc(len) }?;
		Ok(Self {
			device: device.clone(),
			address,
		})
	}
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
/// for the whole device, so neither belongs on the path of every picture. It holds at most as many
/// buffers as were ever alive at once.
pub(crate) struct Buffers {
	device: Arc<dyn Device>,
	layout: Layout,
	free: Arc<FreeList>,
}

type FreeList = Mutex<Vec<Allocation>>;

/// An allocation that returns to its [`Buffers`], or is freed once they are gone.
struct Pooled {
	/// Taken only on drop.
	allocation: Option<Allocation>,
	free: Weak<FreeList>,
}

impl Buffers {
	pub(crate) fn new(device: &Arc<dyn Device>, size: Size) -> Result<Self, Error> {
		Ok(Self {
			device: device.clone(),
			layout: Layout::new(size)?,
			free: Arc::default(),
		})
	}

	pub(crate) fn size(&self) -> Size {
		self.layout.size
	}

	/// An empty pool of another size on the same device.
	pub(crate) fn resized(&self, size: Size) -> Result<Self, Error> {
		Self::new(&self.device, size)
	}

	/// A buffer with unspecified contents.
	pub(crate) fn alloc(&self) -> Result<Buffer, Error> {
		let recycled = lock(&self.free).pop();
		let allocation = match recycled {
			Some(allocation) => allocation,
			None => Allocation::new(&self.device, self.layout.len)?,
		};
		let address = allocation.address;
		let memory = Memory::Pooled(Pooled {
			allocation: Some(allocation),
			free: Arc::downgrade(&self.free),
		});
		Ok(Buffer::allocated(self.device.clone(), self.layout, address, memory))
	}
}

impl Drop for Pooled {
	fn drop(&mut self) {
		if let Some(free) = self.free.upgrade() {
			lock(&free).extend(self.allocation.take());
		}
	}
}

/// Lock `mutex` even if a panicking thread held it: the data behind every one here stays whole.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
	mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod test;
