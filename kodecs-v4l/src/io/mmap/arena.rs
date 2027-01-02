use std::{io, mem, num::NonZeroU32, ops::Range, ptr::NonNull, slice, sync::Arc};

use crate::buffer::{self, Metadata};
use crate::device::{Claim, Handle};
use crate::rattle::{queue_slot_transition, SlotOperation};
use crate::sys::*;
use crate::timestamp::Timestamp;
use crate::v4l2;

/// The most planes a buffer has (`VIDEO_MAX_PLANES`).
pub(crate) const MAX_PLANES: usize = 8;

/// One plane of one buffer mapped into this process, unmapped when dropped.
struct Mapping {
	ptr: NonNull<u8>,
	len: usize,
}

// SAFETY: a mapping is plain memory this value alone owns, like a `Box<[u8]>`.
unsafe impl Send for Mapping {}
// SAFETY: shared access only hands out `&[u8]`.
unsafe impl Sync for Mapping {}

impl Mapping {
	/// Takes ownership of `len` bytes mapped at `ptr`.
	///
	/// # Safety
	///
	/// `ptr` must start a readable and writable mapping of `len` bytes that
	/// nothing else in this process uses or unmaps.
	unsafe fn new(ptr: NonNull<u8>, len: usize) -> Self {
		Self { ptr, len }
	}

	/// # Safety
	///
	/// The driver must not write the memory while the slice lives.
	unsafe fn as_slice(&self) -> &[u8] {
		// SAFETY: `new`'s contract makes these `len` readable bytes, which mapped
		// device memory always initializes. `&self` excludes a live `&mut`, and the
		// caller rules out the driver.
		unsafe { slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
	}

	/// # Safety
	///
	/// The driver must neither read nor write the memory while the slice lives.
	unsafe fn as_mut_slice(&mut self) -> &mut [u8] {
		// SAFETY: as in `as_slice`, writable by `new`'s contract, and `&mut self`
		// excludes any other slice.
		unsafe { slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) }
	}
}

impl Drop for Mapping {
	fn drop(&mut self) {
		// munmap fails only on an address range that is not a mapping, which
		// `new`'s contract rules out; there is nothing to do about it here.
		// SAFETY: this value owns the mapping, and every slice of it borrowed this value.
		let _ = unsafe { v4l2::munmap(self.ptr.as_ptr().cast(), self.len) };
	}
}

/// One buffer of a queue.
struct Buffer {
	planes: Vec<Mapping>,
	/// Whether the driver holds the buffer, from a QBUF until the DQBUF or
	/// STREAMOFF that gives it back. The device may access its memory at any time
	/// then, so no slice of it may exist.
	queued: bool,
}

/// A buffer the driver gave back.
pub(crate) struct Dequeued {
	pub(crate) index: u32,
	pub(crate) metadata: Metadata,
	/// The part of each plane that is payload.
	payload: [Range<u32>; MAX_PLANES],
}

impl Dequeued {
	/// The part of `plane` that is payload, ending where the driver stopped
	/// writing. A driver may put a header ahead of it.
	pub(crate) fn payload(&self, plane: usize) -> Range<usize> {
		let Range { start, end } = self.payload[plane];
		start as usize..end as usize
	}
}

/// The buffers of one queue, mapped into this process, and which of them the
/// driver holds.
///
/// Dropping it stops the queue, unmaps every buffer, asks the driver to free
/// them, then releases its claim on the queue.
pub(crate) struct Arena {
	/// Fields drop after `Drop::drop`, so the queue stays claimed until its
	/// buffers are freed.
	claim: Claim,
	bufs: Vec<Buffer>,
	buf_type: buffer::Type,
	/// Whether the driver holds buffers that a zero-count REQBUFS frees.
	requested: bool,
	streaming: bool,
}

impl Arena {
	/// Claims the `buf_type` queue of `handle`, asks the driver for `count`
	/// buffers, and maps each one.
	///
	/// The driver may grant more or fewer than `count`; none at all fails with
	/// [`io::ErrorKind::InvalidInput`]. Another arena holding the queue fails it
	/// with [`io::ErrorKind::ResourceBusy`].
	pub(crate) fn new(handle: &Arc<Handle>, buf_type: buffer::Type, count: NonZeroU32) -> io::Result<Self> {
		let mut arena = Arena {
			claim: handle.claim(buf_type)?,
			bufs: Vec::new(),
			buf_type,
			requested: false,
			streaming: false,
		};
		// A failure partway drops the arena, which undoes what it did so far.
		arena.allocate(count.get())?;
		Ok(arena)
	}

	pub(crate) fn handle(&self) -> &Handle {
		self.claim.handle()
	}

	pub(crate) fn is_streaming(&self) -> bool {
		self.streaming
	}

	/// How many buffers the driver holds.
	pub(crate) fn queued(&self) -> usize {
		self.bufs.iter().filter(|buf| buf.queued).count()
	}

	/// A buffer the driver doesn't hold.
	pub(crate) fn free(&self) -> Option<u32> {
		self.bufs.iter().enumerate().find_map(|(index, buf)| {
			queue_slot_transition(index, self.bufs.len(), buf.queued, SlotOperation::Inspect).map(|_| index as u32)
		})
	}

	/// How many planes buffer `index` has.
	pub(crate) fn planes(&self, index: u32) -> usize {
		self.bufs.get(index as usize).map_or(0, |buf| buf.planes.len())
	}

	/// One plane of a buffer the driver doesn't hold.
	pub(crate) fn plane(&self, index: u32, plane: usize) -> Option<&[u8]> {
		let index = usize::try_from(index).ok()?;
		let buf = self.bufs.get(index).filter(|buf| {
			queue_slot_transition(index, self.bufs.len(), buf.queued, SlotOperation::Inspect).is_some()
		})?;
		// SAFETY: the driver doesn't hold the buffer, and queueing it takes
		// `&mut self`, which this slice's borrow excludes. A decoder may still read
		// a picture it gave back, as a reference, but the UAPI has it write none.
		buf.planes.get(plane).map(|plane| unsafe { plane.as_slice() })
	}

	/// One plane of an output buffer the driver doesn't hold.
	pub(crate) fn plane_mut(&mut self, index: u32, plane: usize) -> Option<&mut [u8]> {
		// A decoder still reads the capture buffers it gave back.
		debug_assert_eq!(self.buf_type, buffer::Type::OutputMplane);
		let index = usize::try_from(index).ok()?;
		let count = self.bufs.len();
		let buf = self
			.bufs
			.get_mut(index)
			.filter(|buf| queue_slot_transition(index, count, buf.queued, SlotOperation::Inspect).is_some())?;
		// SAFETY: the driver doesn't hold the buffer, and queueing it takes
		// `&mut self`, which this slice's borrow excludes. A driver is done reading
		// an output buffer when it gives it back.
		buf.planes.get_mut(plane).map(|plane| unsafe { plane.as_mut_slice() })
	}

	/// Asks the driver for `count` buffers and maps each one.
	fn allocate(&mut self, count: u32) -> io::Result<()> {
		let granted = self.request_buffers(count)?;
		self.requested = true;
		if granted == 0 {
			return Err(io::Error::new(
				io::ErrorKind::InvalidInput,
				"the driver granted no buffers",
			));
		}

		for index in 0..granted {
			let (desc, planes) = self.ioctl(v4l2::vidioc::VIDIOC_QUERYBUF, index, |_, _| {})?;
			let count = if self.buf_type.is_multiplanar() {
				desc.length as usize
			} else {
				1
			};
			let planes = planes.get(..count).ok_or_else(|| {
				io::Error::new(
					io::ErrorKind::InvalidData,
					format!("the driver's buffer {index} has {count} planes"),
				)
			})?;
			let planes = planes.iter().map(|plane| self.map(plane)).collect::<io::Result<_>>()?;
			self.bufs.push(Buffer { planes, queued: false });
		}
		Ok(())
	}

	/// Maps the plane QUERYBUF described.
	fn map(&self, plane: &v4l2_plane) -> io::Result<Mapping> {
		let len = mapping_len(plane.length)?;
		// SAFETY: a queue of `V4L2_MEMORY_MMAP` buffers fills in `mem_offset`.
		let offset = mmap_offset(unsafe { plane.m.mem_offset })?;
		let ptr = v4l2::mmap(self.handle().fd(), len, offset)?;
		let ptr = NonNull::new(ptr.cast()).ok_or_else(|| io::Error::other("mmap returned null"))?;
		// SAFETY: a fresh MAP_SHARED read/write mapping of `len` bytes, which
		// nothing else knows of.
		Ok(unsafe { Mapping::new(ptr, len) })
	}

	/// Queues every buffer the driver doesn't hold, for it to fill.
	pub(crate) fn queue_free(&mut self) -> io::Result<()> {
		while let Some(index) = self.free() {
			self.queue(index, &[], Timestamp::default())?;
		}
		Ok(())
	}

	/// Hands buffer `index` to the driver (`VIDIOC_QBUF`). An output buffer holds
	/// `used` bytes in each plane, and a codec copies its `timestamp` to what it
	/// makes of it; a capture queue ignores both.
	///
	/// On failure the buffer stays with userspace.
	pub(crate) fn queue(&mut self, index: u32, used: &[u32], timestamp: Timestamp) -> io::Result<()> {
		let index = usize::try_from(index).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
		let (next, lens): (bool, Vec<_>) = match self.bufs.get(index) {
			Some(buf) => {
				let next = queue_slot_transition(index, self.bufs.len(), buf.queued, SlotOperation::Queue)
					.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
				let lens = buf
					.planes
					.iter()
					.map(|plane| {
						u32::try_from(plane.len).map_err(|_| {
							io::Error::new(io::ErrorKind::InvalidData, "the driver's plane is too large for V4L2")
						})
					})
					.collect::<io::Result<_>>()?;
				(next, lens)
			}
			None => return Err(io::Error::from(io::ErrorKind::InvalidInput)),
		};
		// `&mut self` rules out a slice of the buffer, which `queued` forbids from
		// here on.
		self.ioctl(v4l2::vidioc::VIDIOC_QBUF, index as u32, |desc, planes| {
			desc.timestamp.tv_sec = timestamp.sec;
			desc.timestamp.tv_usec = timestamp.usec as _;
			for (plane, len) in planes.iter_mut().zip(lens) {
				plane.length = len;
			}
			for (plane, used) in planes.iter_mut().zip(used) {
				plane.bytesused = *used;
			}
		})?;
		self.bufs[index].queued = next;
		Ok(())
	}

	/// Takes back a buffer the driver is done with (`VIDIOC_DQBUF`), failing with
	/// [`io::ErrorKind::WouldBlock`] when there is none.
	///
	/// [`io::ErrorKind::InvalidData`] means the driver named a buffer it doesn't hold.
	pub(crate) fn dequeue(&mut self) -> io::Result<Dequeued> {
		let (desc, planes) = self.ioctl(v4l2::vidioc::VIDIOC_DQBUF, 0, |_, _| {})?;
		let count = self.bufs.len();
		let index = match usize::try_from(desc.index) {
			Ok(index) => index,
			Err(_) => {
				return Err(io::Error::new(
					io::ErrorKind::InvalidData,
					format!(
						"the driver returned buffer {} of {count}, which it does not hold",
						desc.index
					),
				))
			}
		};
		let held = self.bufs.get(index).is_some_and(|buf| buf.queued);
		let next = queue_slot_transition(index, count, held, SlotOperation::Dequeue).ok_or_else(|| {
			io::Error::new(
				io::ErrorKind::InvalidData,
				format!(
					"the driver returned buffer {} of {count}, which it does not hold",
					desc.index
				),
			)
		})?;
		let buf = &mut self.bufs[index];
		buf.queued = next;
		let payload = planes.map(|plane| {
			let (start, end) = crate::rattle::payload_range(plane.data_offset, plane.bytesused);
			start..end
		});
		Ok(Dequeued {
			index: desc.index,
			metadata: Metadata::from_raw(&desc),
			// `bytesused` counts the header that `data_offset` skips.
			payload,
		})
	}

	/// Starts the queue (`VIDIOC_STREAMON`).
	pub(crate) fn start(&mut self) -> io::Result<()> {
		self.stream(v4l2::vidioc::VIDIOC_STREAMON)?;
		self.streaming = true;
		Ok(())
	}

	/// Stops the queue and takes every buffer back from the driver
	/// (`VIDIOC_STREAMOFF`), even ones queued before it ever started.
	pub(crate) fn stop(&mut self) -> io::Result<()> {
		self.stream(v4l2::vidioc::VIDIOC_STREAMOFF)?;
		self.streaming = false;
		let count = self.bufs.len();
		for (index, buf) in self.bufs.iter_mut().enumerate() {
			if let Some(next) = queue_slot_transition(index, count, buf.queued, SlotOperation::StreamOff) {
				buf.queued = next;
			}
		}
		Ok(())
	}

	fn stream(&self, request: v4l2::vidioc::_IOC_TYPE) -> io::Result<()> {
		let mut typ = self.buf_type as u32;
		// SAFETY: the fd is open while `claim` lives, and STREAMON and STREAMOFF
		// each read one buffer type.
		unsafe { v4l2::ioctl(self.handle().fd(), request, (&raw mut typ).cast()) }
	}

	/// Asks for `count` buffers, returning how many the driver granted
	/// (`VIDIOC_REQBUFS`); zero frees them all.
	fn request_buffers(&self, count: u32) -> io::Result<u32> {
		let mut desc = v4l2_requestbuffers {
			count,
			type_: self.buf_type as u32,
			memory: v4l2_memory_V4L2_MEMORY_MMAP,
			// SAFETY: `v4l2_requestbuffers` is integers, valid as zeros.
			..unsafe { mem::zeroed() }
		};
		// SAFETY: the fd is open while `claim` lives, and REQBUFS reads and writes
		// one `v4l2_requestbuffers`.
		unsafe { v4l2::ioctl(self.handle().fd(), v4l2::vidioc::VIDIOC_REQBUFS, (&raw mut desc).cast())? };
		Ok(desc.count)
	}

	/// Issues `request`, one of QUERYBUF, QBUF, and DQBUF, on buffer `index` once
	/// `fill` has set what it reads.
	///
	/// The planes come back beside the buffer, whose pointer to them is stale. A
	/// single-planar buffer comes back as one plane.
	fn ioctl(
		&self,
		request: v4l2::vidioc::_IOC_TYPE,
		index: u32,
		fill: impl FnOnce(&mut v4l2_buffer, &mut [v4l2_plane; MAX_PLANES]),
	) -> io::Result<(v4l2_buffer, [v4l2_plane; MAX_PLANES])> {
		// SAFETY: `v4l2_plane` is integers and a union of integers, valid as zeros.
		let mut planes: [v4l2_plane; MAX_PLANES] = unsafe { mem::zeroed() };
		let mut desc = v4l2_buffer {
			index,
			type_: self.buf_type as u32,
			memory: v4l2_memory_V4L2_MEMORY_MMAP,
			// SAFETY: `v4l2_buffer` is integers, a null-able pointer union, and a
			// `timeval`, all valid as zeros.
			..unsafe { mem::zeroed() }
		};
		fill(&mut desc, &mut planes);
		if self.buf_type.is_multiplanar() {
			// The kernel takes any array long enough for the buffer.
			desc.length = MAX_PLANES as u32;
			desc.m.planes = planes.as_mut_ptr();
		}
		// SAFETY: the fd is open while `claim` lives, and each of these requests
		// reads and writes one `v4l2_buffer`, whose `planes` points at `length` of
		// them that outlive the call. A single-planar one holds no pointer.
		unsafe { v4l2::ioctl(self.handle().fd(), request, (&raw mut desc).cast())? };
		if !self.buf_type.is_multiplanar() {
			planes[0].bytesused = desc.bytesused;
			planes[0].length = desc.length;
			// SAFETY: a single-planar `V4L2_MEMORY_MMAP` buffer uses `offset`.
			planes[0].m.mem_offset = unsafe { desc.m.offset };
		}
		Ok((desc, planes))
	}
}

/// Converts a driver's plane length to one a slice may have: at most `isize::MAX`,
/// which 32 bits exceed on a 32-bit target.
fn mapping_len(length: u32) -> io::Result<usize> {
	isize::try_from(length).map(isize::unsigned_abs).map_err(|_| {
		io::Error::new(
			io::ErrorKind::InvalidData,
			format!("the driver's {length}-byte plane is longer than a slice may be"),
		)
	})
}

/// Converts a driver's mmap cookie to `off_t`, which is 32-bit and signed on
/// 32-bit targets, where a cookie with the top bit set would wrap negative.
fn mmap_offset(offset: u32) -> io::Result<libc::off_t> {
	// Widening first keeps the conversion fallible only where `off_t` is narrow.
	libc::off_t::try_from(u64::from(offset)).map_err(|_| {
		io::Error::new(
			io::ErrorKind::InvalidData,
			format!("the driver's mmap offset {offset:#x} overflows off_t"),
		)
	})
}

impl Drop for Arena {
	fn drop(&mut self) {
		if !self.requested {
			return;
		}
		// Each fails once the device is gone (ENODEV), and then the kernel stops the
		// queue and frees the buffers itself when the last fd closes. Retry EINTR so a
		// signal does not leave the queue streaming before unmapping the buffers.
		while matches!(self.stop(), Err(ref err) if err.kind() == io::ErrorKind::Interrupted) {}
		// The driver frees a buffer only once nothing maps it.
		self.bufs.clear();
		while matches!(
			self.request_buffers(0),
			Err(ref err) if err.kind() == io::ErrorKind::Interrupted
		) {}
	}
}

#[cfg(test)]
mod test;
