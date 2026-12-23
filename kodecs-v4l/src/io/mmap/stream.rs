use std::num::NonZeroU32;
use std::time::{Duration, Instant};
use std::{io, sync::Arc};

use crate::buffer::{Flags, Metadata, Type};
use crate::device::{Device, Handle};
use crate::format::description;
use crate::io::mmap::arena::Arena;
use crate::sys::*;
use crate::v4l2;

/// The queue a stream captures from.
const QUEUE: Type = Type::VideoCapture;

/// A capture queue whose memory-mapped buffers the driver fills with frames.
///
/// The stream holds its own [`Handle`], so it may outlive the [`Device`] it was
/// opened on. It owns its buffers: dropping it stops capture, unmaps every
/// buffer, and asks the driver to free them.
///
/// A [`Device`] holds at most one stream: a second [`new`](Stream::new) fails
/// until the first drops.
pub struct Stream {
	handle: Arc<Handle>,
	/// Drops after `Drop::drop` stops the queue, as the driver frees no buffer
	/// that it may still write.
	arena: Arena,
	timeout: Option<Duration>,
	/// The length of a frame the driver reports as zero bytes long.
	unreported_len: u32,
	/// Index of the buffer userspace holds from the previous dequeue, which the
	/// next [`Stream::next_frame`] queues back first. `None` before the first
	/// dequeue or after a wait that dequeued nothing.
	held: Option<u32>,
	/// Frames skipped because the driver flagged them [`Flags::ERROR`].
	damaged: u64,
}

impl Stream {
	/// Asks the driver for `buffers` buffers, maps and queues each one, and
	/// starts capturing (`VIDIOC_STREAMON`).
	///
	/// The driver may grant more or fewer than `buffers`; none at all fails
	/// with [`io::ErrorKind::InvalidInput`]. A second stream on a `dev` that
	/// already has one fails with [`io::ErrorKind::ResourceBusy`].
	///
	/// `timeout` is how long each [`next_frame`](Self::next_frame) waits for a
	/// frame: `None` waits forever, and zero takes only a frame that is ready.
	pub fn new(dev: &Device, buffers: NonZeroU32, timeout: Option<Duration>) -> io::Result<Self> {
		let mut arena = Arena::new(&dev.handle, QUEUE)?;
		if arena.allocate(buffers.get())? == 0 {
			return Err(io::Error::new(
				io::ErrorKind::InvalidInput,
				"the driver granted no buffers",
			));
		}

		let mut stream = Stream {
			handle: dev.handle(),
			// Read once the buffers exist, when drivers refuse to change the format.
			unreported_len: unreported_len(dev)?,
			arena,
			timeout,
			held: None,
			damaged: 0,
		};
		// A failure drops the stream, whose STREAMOFF reclaims the buffers queued
		// so far even on a queue that never started.
		for index in 0..stream.arena.len() {
			stream.queue(index as u32)?;
		}
		let mut typ = QUEUE as u32;
		// SAFETY: the fd is open while `handle` lives, and STREAMON reads one
		// buffer type.
		unsafe { v4l2::ioctl(stream.handle.fd(), v4l2::vidioc::VIDIOC_STREAMON, (&raw mut typ).cast())? };
		Ok(stream)
	}

	/// Returns how many damaged frames this stream has skipped.
	///
	/// [`next_frame`](Self::next_frame) never returns a frame the driver flagged
	/// with [`Flags::ERROR`]; a count that climbs points at the camera's
	/// connection, such as a USB link losing packets.
	pub fn damaged_frames(&self) -> u64 {
		self.damaged
	}

	/// Waits for the next frame, first handing the previous frame's buffer
	/// back to the driver.
	///
	/// The returned slice is the frame, without the rest of its buffer. It
	/// borrows the stream, so it lives only until the next call, when the driver
	/// may overwrite it: copy out what you keep.
	///
	/// Some drivers report no size for a frame, such as v4l2loopback when the
	/// program feeding it sets none. That frame is the size its format says
	/// ([`Format::size`](crate::Format::size)), or empty in a compressed format,
	/// whose frames vary in size.
	///
	/// A frame the driver flagged as damaged ([`Flags::ERROR`]), such as one torn
	/// by a lost USB packet, is skipped and counted in
	/// [`damaged_frames`](Self::damaged_frames), and the wait goes on for the
	/// next within the same timeout.
	///
	/// A wait that outlasts the timeout given to [`new`](Self::new) fails with
	/// [`io::ErrorKind::TimedOut`] and can be retried.
	///
	/// An [`io::ErrorKind::InvalidData`] error means the driver dequeued a
	/// buffer it never granted, which leaves rotation, or reported more bytes
	/// than the buffer holds.
	pub fn next_frame(&mut self) -> io::Result<(&[u8], Metadata)> {
		// A deadline past what the clock can hold never comes.
		let deadline = self.timeout.and_then(|timeout| Instant::now().checked_add(timeout));

		let v4l2_buf = loop {
			if let Some(index) = self.held {
				// After a timed-out dequeue the driver already holds every buffer, and
				// queueing one twice fails with EINVAL.
				self.queue(index)?;
				self.held = None;
			}

			if !self.handle.poll(libc::POLLIN, deadline)? {
				return Err(io::Error::new(io::ErrorKind::TimedOut, "no frame arrived"));
			}

			let mut v4l2_buf = super::buffer_desc(QUEUE);
			// SAFETY: as for QBUF, and DQBUF writes the dequeued buffer's fields back.
			unsafe {
				v4l2::ioctl(self.handle.fd(), v4l2::vidioc::VIDIOC_DQBUF, (&raw mut v4l2_buf).cast())?;
			}
			// Checked before holding it, so a bad index is never queued back.
			self.arena.get(v4l2_buf.index)?;
			self.held = Some(v4l2_buf.index);

			if !Flags::from(v4l2_buf.flags).contains(Flags::ERROR) {
				break v4l2_buf;
			}
			self.damaged += 1;
			// The next buffer may be ready too, so the poll alone wouldn't end this.
			if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
				return Err(io::Error::new(io::ErrorKind::TimedOut, "only damaged frames arrived"));
			}
		};

		let buf = self.arena.get(v4l2_buf.index)?;
		let len = match v4l2_buf.bytesused {
			0 => self.unreported_len,
			len => len,
		};
		let frame = buf.get(..len as usize).ok_or_else(|| {
			io::Error::new(
				io::ErrorKind::InvalidData,
				format!("the driver returned a {len}-byte frame in a {}-byte buffer", buf.len()),
			)
		})?;
		let metadata = Metadata {
			flags: v4l2_buf.flags.into(),
			field: v4l2_buf.field,
			timestamp: crate::Timestamp {
				sec: v4l2_buf.timestamp.tv_sec,
				usec: v4l2_buf.timestamp.tv_usec as libc::time_t,
			},
			sequence: v4l2_buf.sequence,
		};
		Ok((frame, metadata))
	}

	fn queue(&mut self, index: u32) -> io::Result<()> {
		let mut v4l2_buf = v4l2_buffer {
			index,
			..super::buffer_desc(QUEUE)
		};
		// SAFETY: the fd is open while `handle` lives, and QBUF reads and writes
		// one single-planar `v4l2_buffer`, which holds no pointers to pass. No
		// frame is lent out, as each borrows the stream that `&mut self` holds.
		unsafe { v4l2::ioctl(self.handle.fd(), v4l2::vidioc::VIDIOC_QBUF, (&raw mut v4l2_buf).cast()) }
	}
}

impl Drop for Stream {
	fn drop(&mut self) {
		let mut typ = QUEUE as u32;
		// Fails once the device is gone (ENODEV), which stops the queue anyway.
		// SAFETY: as for STREAMON.
		let _ = unsafe { v4l2::ioctl(self.handle.fd(), v4l2::vidioc::VIDIOC_STREAMOFF, (&raw mut typ).cast()) };
	}
}

/// The length of a frame whose size the driver leaves at zero: the whole image
/// in a raw format, or nothing in a compressed one, whose frames vary, or in one
/// the driver doesn't describe.
///
/// Linux 6.12's own capture drivers all report the size. v4l2loopback, which
/// isn't among them, passes on whatever its writer set.
fn unreported_len(dev: &Device) -> io::Result<u32> {
	let format = dev.format()?;
	for description in dev.formats() {
		match description {
			Ok(description) if description.fourcc == format.fourcc => {
				let compressed = description.flags.contains(description::Flags::COMPRESSED);
				return Ok(if compressed { 0 } else { format.size });
			}
			Ok(_) => {}
			Err(err) if err.raw_os_error() == Some(libc::ENOTTY) => break,
			Err(err) => return Err(err),
		}
	}
	Ok(0)
}

#[cfg(test)]
mod test;
