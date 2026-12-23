use std::io;
use std::num::NonZeroU32;
use std::time::{Duration, Instant};

use crate::buffer::{Flags, Metadata, Type};
use crate::device::Device;
use crate::format::description;
use crate::io::mmap::arena::Arena;

/// A capture queue whose memory-mapped buffers the driver fills with frames.
///
/// The stream holds its own [`Handle`](crate::device::Handle), so it may outlive the [`Device`] it was
/// opened on. It owns its buffers: dropping it stops capture, unmaps every
/// buffer, and asks the driver to free them.
///
/// A [`Device`] holds at most one stream: a second [`new`](Stream::new) fails
/// until the first drops.
pub struct Stream {
	arena: Arena,
	timeout: Option<Duration>,
	/// The length of a frame the driver reports as zero bytes long.
	unreported_len: u32,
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
		let mut stream = Stream {
			arena: Arena::new(&dev.handle, Type::Capture, buffers)?,
			// Read once the buffers exist, when drivers refuse to change the format.
			unreported_len: unreported_len(dev)?,
			timeout,
			damaged: 0,
		};
		// A failure drops the stream, whose arena takes back the buffers queued so
		// far even on a queue that never started.
		stream.arena.queue_free()?;
		stream.arena.start()?;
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
	/// buffer it does not hold, which leaves rotation, or reported more bytes
	/// than the buffer holds.
	pub fn next_frame(&mut self) -> io::Result<(&[u8], Metadata)> {
		// A deadline past what the clock can hold never comes.
		let deadline = self.timeout.and_then(|timeout| Instant::now().checked_add(timeout));

		let dequeued = loop {
			// Only the previous frame's, and none after a wait that timed out.
			self.arena.queue_free()?;

			if self.arena.handle().poll(libc::POLLIN, deadline)? == 0 {
				return Err(io::Error::new(io::ErrorKind::TimedOut, "no frame arrived"));
			}
			let dequeued = self.arena.dequeue()?;
			if !dequeued.metadata.flags.contains(Flags::ERROR) {
				break dequeued;
			}
			self.damaged += 1;
			// The next buffer may be ready too, so the poll alone wouldn't end this.
			if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
				return Err(io::Error::new(io::ErrorKind::TimedOut, "only damaged frames arrived"));
			}
		};

		let buf = self.arena.plane(dequeued.index, 0).unwrap_or_default();
		let len = match dequeued.payload(0).end {
			0 => self.unreported_len as usize,
			len => len,
		};
		let frame = buf.get(..len).ok_or_else(|| {
			io::Error::new(
				io::ErrorKind::InvalidData,
				format!("the driver returned a {len}-byte frame in a {}-byte buffer", buf.len()),
			)
		})?;
		Ok((frame, dequeued.metadata))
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
