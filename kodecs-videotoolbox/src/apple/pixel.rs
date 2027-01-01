use super::{check, created};
use crate::{Error, Range, config::frame_len};
use objc2_core_foundation::CFRetained;
use objc2_core_video::*;
use std::ptr::{self, NonNull};

pub(super) fn format(range: Range) -> u32 {
	match range {
		Range::Video => kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
		Range::Full => kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
	}
}

/// Retained 8-bit NV12 surface. Clones share the underlying CVPixelBuffer.
#[derive(Clone, Debug)]
pub struct PixelBuffer(CFRetained<CVPixelBuffer>);

// Core Video's retain/release operations and read-only base-address locks are
// safe to use from any thread. The wrapper never exposes mutable access and
// keeps the retained pixel buffer alive for every operation.
unsafe impl Send for PixelBuffer {}
unsafe impl Sync for PixelBuffer {}

impl PixelBuffer {
	/// Import an existing NV12 buffer without copying.
	///
	/// # Safety
	/// Every visible byte of both planes must be initialized and readable before a safe method can
	/// read it: a new `CVPixelBuffer` may hold uninitialized memory, which this can't detect.
	///
	/// Until every clone of the returned surface is dropped, and every encoder it was submitted to
	/// has released it, nothing may write to the buffer's planes or change its attachments, on any
	/// thread or through any other reference, `IOSurface` or texture included. Safe methods read the
	/// planes from any thread, so a write would race with them.
	pub unsafe fn import(buffer: CFRetained<CVPixelBuffer>) -> Result<Self, Error> {
		let surface = Self(buffer);
		frame_len(surface.width(), surface.height())?;
		let fmt = CVPixelBufferGetPixelFormatType(&surface.0);
		if ![format(Range::Video), format(Range::Full)].contains(&fmt) || CVPixelBufferGetPlaneCount(&surface.0) != 2 {
			return Err(Error::Layout);
		}
		Ok(surface)
	}

	/// Share the Core Video object directly with another framework, for reading only. This surface
	/// may be read from any thread, so the contract of [`Self::import`] holds for the returned
	/// object and its retains too: write to them only after every clone of this surface is dropped and
	/// every encoder it was submitted to has released it. Never write to a decoded picture, as the
	/// decoder may still predict from it.
	pub fn buffer(&self) -> &CFRetained<CVPixelBuffer> {
		&self.0
	}
	/// Luma width in pixels.
	pub fn width(&self) -> usize {
		CVPixelBufferGetWidth(&self.0)
	}
	/// Luma height in pixels.
	pub fn height(&self) -> usize {
		CVPixelBufferGetHeight(&self.0)
	}
	/// Range indicated by the pixel format.
	pub fn range(&self) -> Range {
		if CVPixelBufferGetPixelFormatType(&self.0) == format(Range::Full) {
			Range::Full
		} else {
			Range::Video
		}
	}

	/// Upload tightly packed Y followed by interleaved CbCr.
	pub fn from_nv12(width: usize, height: usize, range: Range, bytes: &[u8]) -> Result<Self, Error> {
		if bytes.len() != frame_len(width, height)? {
			return Err(Error::Layout);
		}
		let mut raw = ptr::null_mut();
		// SAFETY: Core Video allocates the entire backing store and writes its owned result to raw.
		let buffer = unsafe {
			let status = CVPixelBufferCreate(None, width, height, format(range), None, NonNull::from(&mut raw));
			created("CVPixelBufferCreate", status, raw)?
		};
		// SAFETY: nothing else holds this new buffer. The copy below initializes every visible byte
		// before the surface is read or shared, and an error drops it unread.
		let surface = unsafe { Self::import(buffer)? };
		let lock = Lock::new(&surface.0, CVPixelBufferLockFlags(0))?;
		for (row, src) in lock.rows(width, height)?.zip(bytes.chunks_exact(width)) {
			// SAFETY: rows checks both plane extents under the lock. This fresh
			// buffer is still private, and src is a separate, initialized row.
			unsafe {
				ptr::copy_nonoverlapping(src.as_ptr(), row, width);
			}
		}
		drop(lock);
		Ok(surface)
	}

	/// Upload tightly packed Y, Cb and Cr planes.
	pub fn from_i420(width: usize, height: usize, range: Range, bytes: &[u8]) -> Result<Self, Error> {
		if bytes.len() != frame_len(width, height)? {
			return Err(Error::Layout);
		}
		let (y, chroma) = bytes.split_at(width * height);
		let (u, v) = chroma.split_at(chroma.len() / 2);
		let mut packed = Vec::with_capacity(bytes.len());
		packed.extend_from_slice(y);
		packed.extend(u.iter().zip(v).flat_map(|(&a, &b)| [a, b]));
		Self::from_nv12(width, height, range, &packed)
	}

	/// Copy out visible rows without Core Video padding.
	pub fn to_nv12(&self) -> Result<Vec<u8>, Error> {
		let (w, h) = (self.width(), self.height());
		let mut packed = vec![0; frame_len(w, h)?];
		// kCVPixelBufferLock_ReadOnly = 1.
		let lock = Lock::new(&self.0, CVPixelBufferLockFlags(1))?;
		for (row, dst) in lock.rows(w, h)?.zip(packed.chunks_exact_mut(w)) {
			// SAFETY: the read lock holds each checked plane alive, and the
			// fresh destination holds w distinct bytes per visible row.
			unsafe {
				ptr::copy_nonoverlapping(row, dst.as_mut_ptr(), w);
			}
		}
		Ok(packed)
	}

	/// Download as packed Y, Cb and Cr planes.
	pub fn to_i420(&self) -> Result<Vec<u8>, Error> {
		let mut bytes = self.to_nv12()?;
		let uv = &mut bytes[self.width() * self.height()..];
		let copy = uv.to_vec();
		let (u, v) = uv.split_at_mut(copy.len() / 2);
		for ((a, b), pair) in u.iter_mut().zip(v).zip(copy.as_chunks::<2>().0) {
			*a = pair[0];
			*b = pair[1];
		}
		Ok(bytes)
	}
}

struct Lock<'a>(&'a CVPixelBuffer, CVPixelBufferLockFlags);

impl<'a> Lock<'a> {
	fn new(buffer: &'a CVPixelBuffer, flags: CVPixelBufferLockFlags) -> Result<Self, Error> {
		// SAFETY: the retained buffer outlives the lock, balanced in Drop.
		check("CVPixelBufferLockBaseAddress", unsafe {
			CVPixelBufferLockBaseAddress(buffer, flags)
		})?;
		Ok(Self(buffer, flags))
	}

	fn rows(&self, width: usize, height: usize) -> Result<impl Iterator<Item = *mut u8> + '_, Error> {
		let plane = |index, rows: usize| {
			let base = CVPixelBufferGetBaseAddressOfPlane(self.0, index).cast::<u8>();
			let stride = CVPixelBufferGetBytesPerRowOfPlane(self.0, index);
			if base.is_null()
				|| stride < width
				|| CVPixelBufferGetHeightOfPlane(self.0, index) < rows
				|| stride.checked_mul(rows).is_none_or(|n| n > isize::MAX as usize)
			{
				return Err(Error::Layout);
			}
			Ok((0..rows).map(move |y| base.wrapping_add(y * stride)))
		};
		Ok(plane(0, height)?.chain(plane(1, height / 2)?))
	}
}

impl Drop for Lock<'_> {
	fn drop(&mut self) {
		// SAFETY: these are the exact buffer and flags of the successful lock.
		unsafe {
			CVPixelBufferUnlockBaseAddress(self.0, self.1);
		}
	}
}
