use std::io;
use std::num::NonZeroU32;
use std::sync::Arc;

use crate::buffer::{Flags, Metadata, Type};
use crate::device::Handle;
use crate::io::mmap::arena::{Arena, Dequeued};
use crate::timestamp::Timestamp;

/// The buffers that feed a codec: raw pictures to an encoder, coded frames to a
/// decoder.
///
/// Fill one from [`buffer`](Self::buffer), queue it, and take it back with
/// [`reclaim`](Self::reclaim) once the codec has read it. Dropping the queue stops
/// it and frees its buffers.
pub struct Output {
	arena: Arena,
}

impl Output {
	pub(super) fn new(handle: &Arc<Handle>, buffers: NonZeroU32) -> io::Result<Self> {
		Ok(Self {
			arena: Arena::new(handle, Type::OutputMplane, buffers)?,
		})
	}

	/// Returns a buffer to fill, or `None` until [`reclaim`](Self::reclaim) takes
	/// one back.
	pub fn buffer(&mut self) -> Option<OutputBuffer<'_>> {
		let index = self.arena.free()?;
		Some(OutputBuffer {
			arena: &mut self.arena,
			index,
		})
	}

	/// Takes back one buffer the codec has read, returning what the driver said
	/// about it, or `None` if none is ready.
	///
	/// [`Flags::ERROR`] marks one the codec gave up on, whose
	/// [`timestamp`](Metadata::timestamp) names the picture lost. Call this until it
	/// returns `None`: a finished buffer nobody takes keeps `wait` returning.
	pub fn reclaim(&mut self) -> io::Result<Option<Metadata>> {
		// The kernel fails a dequeue from a queue that isn't streaming.
		if !self.arena.is_streaming() {
			return Ok(None);
		}
		match self.arena.dequeue() {
			Ok(dequeued) => Ok(Some(dequeued.metadata)),
			Err(err) if err.kind() == io::ErrorKind::WouldBlock => Ok(None),
			Err(err) => Err(err),
		}
	}

	/// How many buffers the codec holds, ones it has read but
	/// [`reclaim`](Self::reclaim) hasn't taken back included.
	pub fn queued(&self) -> usize {
		self.arena.queued()
	}

	/// Starts the queue (`VIDIOC_STREAMON`). Buffers may be queued before or after.
	pub fn start(&mut self) -> io::Result<()> {
		self.arena.start()
	}

	/// Stops the queue and takes every buffer back, read or not
	/// (`VIDIOC_STREAMOFF`).
	///
	/// Stopping and starting it again is how a decoder seeks: it resumes at the
	/// next keyframe. It also ends a drain that will not finish.
	pub fn stop(&mut self) -> io::Result<()> {
		self.arena.stop()
	}
}

/// An [`Output`] buffer to fill, which stays free if it drops before
/// [`queue`](Self::queue).
pub struct OutputBuffer<'a> {
	arena: &'a mut Arena,
	index: u32,
}

impl OutputBuffer<'_> {
	/// How many planes the buffer has.
	pub fn planes(&self) -> usize {
		self.arena.planes(self.index)
	}

	/// All of `plane`, or `None` past the last one.
	///
	/// It still holds what was last written to it, or zeros at first.
	pub fn plane_mut(&mut self, plane: usize) -> Option<&mut [u8]> {
		self.arena.plane_mut(self.index, plane)
	}

	/// Hands the buffer to the codec with the first `used` bytes of each plane
	/// (`VIDIOC_QBUF`).
	///
	/// The codec copies `timestamp` to what it makes of the buffer.
	///
	/// `used` that doesn't name every plane, is zero, or is more than the plane
	/// holds fails with [`io::ErrorKind::InvalidInput`]: the kernel takes zero as
	/// the whole plane. The buffer stays free on any failure.
	pub fn queue(self, used: &[usize], timestamp: Timestamp) -> io::Result<()> {
		let planes = self.planes();
		if planes == 0 || planes > 8 {
			return Err(io::Error::new(
				io::ErrorKind::InvalidData,
				if planes == 0 {
					"the driver reported no planes"
				} else {
					"the driver reported too many planes"
				},
			));
		}
		let lengths: [u32; 8] = std::array::from_fn(|plane| {
			self.arena
				.plane(self.index, plane)
				.map_or(0, |bytes| bytes.len() as u32)
		});
		let mut values = [0u32; 8];
		for (index, value) in used.iter().copied().enumerate().take(8) {
			values[index] = u32::try_from(value).unwrap_or(0);
		}
		if used.len() != planes
			|| used.iter().copied().any(|value| u32::try_from(value).is_err())
			|| !crate::rattle::valid_used(planes as u32, values, lengths)
		{
			return Err(io::Error::new(
				io::ErrorKind::InvalidInput,
				format!(
					"cannot queue {used:?} bytes of planes that hold {:?}",
					&lengths[..planes]
				),
			));
		}
		self.arena.queue(self.index, &values[..planes], timestamp)
	}
}

/// The buffers a codec fills: coded frames from an encoder, pictures from a
/// decoder.
///
/// Dropping the queue stops it and frees its buffers, which a decoder needs before
/// it can take the format of a new picture size.
pub struct Capture {
	arena: Arena,
}

/// What [`Capture::dequeue`] found.
pub enum Dequeue<'a> {
	/// A frame, on loan until it drops.
	Frame(Frame<'a>),
	/// Nothing yet.
	Empty,
	/// Nothing more until the codec resumes, or a decoder's capture queue is
	/// replaced: every frame from before a drain or a resolution change is out.
	Ended,
}

impl Capture {
	pub(super) fn new(handle: &Arc<Handle>, buffers: NonZeroU32) -> io::Result<Self> {
		Ok(Self {
			arena: Arena::new(handle, Type::CaptureMplane, buffers)?,
		})
	}

	/// Queues every buffer for the codec to fill and starts the queue
	/// (`VIDIOC_STREAMON`).
	pub fn start(&mut self) -> io::Result<()> {
		self.arena.queue_free()?;
		self.arena.start()
	}

	/// Stops the queue, dropping any frame in it (`VIDIOC_STREAMOFF`).
	///
	/// Stopping and starting it again resets an encoder, which then starts a new
	/// stream, and ends a drain that will not finish.
	pub fn stop(&mut self) -> io::Result<()> {
		self.arena.stop()
	}

	/// Takes the next frame, without waiting for one.
	///
	/// [`io::ErrorKind::InvalidData`] means the driver returned a buffer it doesn't
	/// hold, or more bytes than the buffer does.
	pub fn dequeue(&mut self) -> io::Result<Dequeue<'_>> {
		// The kernel fails a dequeue from a queue that isn't streaming.
		if !self.arena.is_streaming() {
			return Ok(Dequeue::Empty);
		}
		// Each frame goes back when it drops, so this only repeats one that failed,
		// to report why.
		self.arena.queue_free()?;
		let dequeued = match self.arena.dequeue() {
			Ok(dequeued) => dequeued,
			Err(err) if err.kind() == io::ErrorKind::WouldBlock => return Ok(Dequeue::Empty),
			// EPIPE, past the buffer flagged LAST.
			Err(err) if err.kind() == io::ErrorKind::BrokenPipe => return Ok(Dequeue::Ended),
			Err(err) => return Err(err),
		};
		// From here on, dropping the frame returns the buffer.
		let frame = Frame {
			arena: &mut self.arena,
			dequeued,
		};
		let mut empty = true;
		for plane in 0..frame.planes() {
			let used = frame.dequeued.payload(plane).end;
			let used_u32 = used as u32;
			let len = frame
				.arena
				.plane(frame.dequeued.index, plane)
				.map_or(0, |bytes| bytes.len() as u32);
			if !crate::rattle::valid_payload(used_u32, len) {
				return Err(io::Error::new(
					io::ErrorKind::InvalidData,
					format!("the driver returned {used} bytes in plane {plane}, which holds {len}"),
				));
			}
			empty &= frame.dequeued.payload(plane).is_empty();
		}
		// A driver with nothing left to flag LAST flags a buffer without a frame.
		if crate::rattle::dequeue_kind(empty, frame.dequeued.metadata.flags.contains(Flags::LAST)) == 2 {
			return Ok(Dequeue::Ended);
		}
		Ok(Dequeue::Frame(frame))
	}
}

/// A buffer a codec filled, which goes back to it on drop.
pub struct Frame<'a> {
	arena: &'a mut Arena,
	dequeued: Dequeued,
}

impl Frame<'_> {
	/// What the driver said about the frame.
	///
	/// Its [`timestamp`](Metadata::timestamp) is that of the buffer it was made
	/// from. [`Flags::ERROR`] marks a frame that is damaged or cut short. Not every
	/// encoder sets [`Flags::KEYFRAME`]; read keyframes from the stream.
	pub fn metadata(&self) -> Metadata {
		self.dequeued.metadata
	}

	/// How many planes the buffer has.
	pub fn planes(&self) -> usize {
		self.arena.planes(self.dequeued.index)
	}

	/// The bytes the driver wrote to `plane`, past any header it put ahead of them
	/// (`data_offset`), or `None` past the last plane.
	///
	/// They are empty in a buffer that holds no frame, as some drivers return
	/// before a resolution change.
	pub fn plane(&self, plane: usize) -> Option<&[u8]> {
		let bytes = self.arena.plane(self.dequeued.index, plane)?;
		// `dequeue` checked it fits.
		bytes.get(self.dequeued.payload(plane))
	}
}

impl Drop for Frame<'_> {
	fn drop(&mut self) {
		// Now rather than at the next dequeue, so a codec short of buffers has it
		// during a wait. The next dequeue retries a failure and reports it.
		let _ = self.arena.queue(self.dequeued.index, &[], Timestamp::default());
	}
}

#[cfg(test)]
mod test;
