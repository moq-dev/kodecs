use std::time::{Duration, Instant};
use std::{io, sync::Arc};

use crate::buffer::{Flags, Metadata, Type};
use crate::device::{Device, Handle};
use crate::io::mmap::arena::Arena;
use crate::sys::*;
use crate::v4l2;

mod sealed {
	pub trait Sealed {}
}

/// Marker trait for the lifecycle state of a memory-mapped [`Stream`].
///
/// The states enforce V4L2 queue ordering at compile time:
/// - [`Stopped`]: buffers are allocated and held by userspace; call [`Stream::start`] to queue them and start streaming.
/// - [`Streaming`]: buffers are queued with the driver; call [`Stream::next_frame`] to dequeue frames or [`Stream::stop`] to stop streaming.
pub trait StreamState: sealed::Sealed {}

/// A [`Stream`] whose buffers are allocated but not streaming.
pub struct Stopped;

impl sealed::Sealed for Stopped {}
impl StreamState for Stopped {}

/// A [`Stream`] actively capturing frames from the driver.
///
/// Dropping a `Stream<Streaming>` stops the queue with `VIDIOC_STREAMOFF`.
pub struct Streaming {
	/// Present until [`Stream::stop`] succeeds, so drop runs `STREAMOFF` at most once.
	handle: Option<Arc<Handle>>,
	buf_type: Type,
	/// Index of the buffer userspace currently holds from the previous dequeue,
	/// which the next [`Stream::next_frame`] queues back first. `None` before the first
	/// dequeue or after a wait that dequeued nothing.
	held: Option<usize>,
}

impl Streaming {
	fn disarm(mut self) {
		self.handle = None;
	}
}

impl Drop for Streaming {
	fn drop(&mut self) {
		if let Some(handle) = self.handle.take() {
			// Fails once the device is gone (ENODEV), which stops the queue anyway.
			let _ = streamoff(&handle, self.buf_type);
		}
	}
}

impl sealed::Sealed for Streaming {}
impl StreamState for Streaming {}

fn streamoff(handle: &Handle, buf_type: Type) -> io::Result<()> {
	let mut typ = buf_type as u32;
	// SAFETY: the fd is open while `handle` lives, and STREAMOFF reads one
	// buffer type.
	unsafe {
		v4l2::ioctl(
			handle.fd(),
			v4l2::vidioc::VIDIOC_STREAMOFF,
			&mut typ as *mut _ as *mut std::os::raw::c_void,
		)
	}
}

/// A queue of memory-mapped buffers that the driver fills with frames.
///
/// The stream holds its own [`Handle`], so it may outlive the [`Device`] it was
/// opened on. It owns its buffers: dropping it in either state stops the queue
/// if streaming, unmaps every buffer, and asks the driver to free them.
///
/// A [`Device`] holds at most one stream per queue: a second
/// [`with_buffers`](Stream::with_buffers) for the same [`Type`] fails until the
/// first drops.
///
/// ```compile_fail,E0599
/// # use kodecs_v4l::io::mmap::{Stopped, Stream};
/// fn cannot_read_when_stopped(mut stream: Stream<Stopped>) {
///     let _ = stream.next_frame();
/// }
/// ```
///
/// ```compile_fail,E0599
/// # use kodecs_v4l::io::mmap::{Stream, Streaming};
/// fn cannot_start_when_streaming(stream: Stream<Streaming>) {
///     let _ = stream.start();
/// }
/// ```
pub struct Stream<S: StreamState = Stopped> {
	state: S,
	inner: Box<StreamInner>,
}

struct StreamInner {
	handle: Arc<Handle>,
	arena: Arena,
	buf_type: Type,
	metadata: Metadata,
	timeout: Option<i32>,
	/// Frames skipped because the driver flagged them [`Flags::ERROR`].
	damaged: u64,
}

impl<S: StreamState> Stream<S> {
	/// Sets how long [`Stream<Streaming>::next_frame`](Stream::next_frame) waits for a frame,
	/// saturating at `poll`'s longest wait.
	pub fn set_timeout(&mut self, duration: Duration) {
		self.inner.timeout = Some(i32::try_from(duration.as_millis()).unwrap_or(i32::MAX));
	}

	/// Returns how many damaged frames this stream has skipped since it was
	/// created, restarts included.
	///
	/// [`Stream<Streaming>::next_frame`](Stream::next_frame) never returns a frame
	/// the driver flagged with [`Flags::ERROR`]; a count that climbs points at the
	/// camera's connection, such as a USB link losing packets.
	pub fn damaged_frames(&self) -> u64 {
		self.inner.damaged
	}

	fn queue(&mut self, index: usize) -> io::Result<()> {
		let mut v4l2_buf = v4l2_buffer {
			index: index as u32,
			..super::buffer_desc(self.inner.buf_type)
		};

		// SAFETY: the fd is open while `inner` lives, and QBUF reads and writes
		// one single-planar `v4l2_buffer`, which holds no pointers to pass.
		unsafe {
			v4l2::ioctl(
				self.inner.handle.fd(),
				v4l2::vidioc::VIDIOC_QBUF,
				&mut v4l2_buf as *mut _ as *mut std::os::raw::c_void,
			)?;
		}

		Ok(())
	}
}

impl Stream<Stopped> {
	/// Asks the driver for `buf_count` buffers of `buf_type` and maps each one.
	///
	/// The driver may grant more or fewer than `buf_count`; none at all fails
	/// with [`io::ErrorKind::InvalidInput`]. `buf_type` must be a single-planar
	/// [`Type`]: a multi-planar one fails, as no plane array is passed. A
	/// queue that another stream on `dev` holds fails with
	/// [`io::ErrorKind::ResourceBusy`].
	pub fn with_buffers(dev: &Device, buf_type: Type, buf_count: u32) -> io::Result<Self> {
		let mut arena = Arena::new(&dev.handle, buf_type)?;
		if arena.allocate(buf_count)? == 0 {
			return Err(io::Error::new(
				io::ErrorKind::InvalidInput,
				"the driver granted no buffers",
			));
		}

		Ok(Stream {
			state: Stopped,
			inner: Box::new(StreamInner {
				handle: dev.handle(),
				arena,
				buf_type,
				metadata: Metadata::default(),
				timeout: None,
				damaged: 0,
			}),
		})
	}

	/// Queues every allocated buffer and starts streaming (`VIDIOC_STREAMON`).
	///
	/// A start that fails partway calls `VIDIOC_STREAMOFF` to reclaim what it
	/// queued and hands the [`Stopped`] stream back with the error so callers
	/// can retry cleanly.
	pub fn start(mut self) -> Result<Stream<Streaming>, (io::Error, Self)> {
		let started = (0..self.inner.arena.len())
			.try_for_each(|index| self.queue(index))
			.and_then(|()| {
				let mut typ = self.inner.buf_type as u32;
				// SAFETY: the fd is open while `inner` lives, and STREAMON reads
				// one buffer type.
				unsafe {
					v4l2::ioctl(
						self.inner.handle.fd(),
						v4l2::vidioc::VIDIOC_STREAMON,
						&mut typ as *mut _ as *mut std::os::raw::c_void,
					)
				}
			});
		if let Err(err) = started {
			// The start's error is the one the caller needs; STREAMOFF reclaims any
			// buffers queued before the failure even on a queue that never streamed.
			let _ = streamoff(&self.inner.handle, self.inner.buf_type);
			return Err((err, self));
		}

		let handle = Arc::clone(&self.inner.handle);
		let buf_type = self.inner.buf_type;
		Ok(Stream {
			state: Streaming {
				handle: Some(handle),
				buf_type,
				held: None,
			},
			inner: self.inner,
		})
	}
}

impl Stream<Streaming> {
	/// Stops streaming (`VIDIOC_STREAMOFF`), returning the [`Stopped`] stream
	/// with its allocated buffers intact.
	pub fn stop(self) -> Result<Stream<Stopped>, (io::Error, Self)> {
		if let Err(err) = streamoff(&self.inner.handle, self.inner.buf_type) {
			return Err((err, self));
		}
		let Self { state, inner } = self;
		state.disarm();
		Ok(Stream { state: Stopped, inner })
	}

	/// Waits for the next frame, first handing the previous frame's buffer
	/// back to the driver.
	///
	/// The returned slice is the whole mapped buffer; its first
	/// [`bytesused`](Metadata::bytesused) bytes hold the frame. It borrows the
	/// stream, so it lives only until the next call, when the driver may
	/// overwrite it: copy out what you keep.
	///
	/// A frame the driver flagged as damaged ([`Flags::ERROR`]), such as one torn
	/// by a lost USB packet, is skipped and counted in
	/// [`damaged_frames`](Stream::damaged_frames), and the wait goes on for the
	/// next within the same timeout.
	///
	/// The wait lasts as long as [`set_timeout`](Stream::set_timeout) allows,
	/// forever by default; one that runs out fails with
	/// [`io::ErrorKind::TimedOut`] and can be retried.
	///
	/// An [`io::ErrorKind::InvalidData`] error means the driver dequeued a
	/// buffer index it never granted; that buffer leaves rotation, so restart
	/// the stream.
	pub fn next_frame(&mut self) -> io::Result<(&[u8], &Metadata)> {
		let deadline = self
			.inner
			.timeout
			.map(|ms| Instant::now() + Duration::from_millis(ms.unsigned_abs().into()));
		let mut wait = self.inner.timeout.unwrap_or(-1);

		let v4l2_buf = loop {
			if let Some(index) = self.state.held {
				// After a timed-out dequeue the driver already holds every buffer, and
				// queueing one twice fails with EINVAL.
				self.queue(index)?;
				self.state.held = None;
			}

			if self.inner.handle.poll(libc::POLLIN, wait)? == 0 {
				return Err(io::Error::new(io::ErrorKind::TimedOut, "VIDIOC_DQBUF"));
			}

			let mut v4l2_buf = super::buffer_desc(self.inner.buf_type);
			// SAFETY: as for QBUF, and DQBUF writes the dequeued buffer's fields back.
			unsafe {
				v4l2::ioctl(
					self.inner.handle.fd(),
					v4l2::vidioc::VIDIOC_DQBUF,
					&mut v4l2_buf as *mut _ as *mut std::os::raw::c_void,
				)?;
			}
			// Checked before holding it, so a bad index is never queued back.
			self.inner.arena.get(v4l2_buf.index)?;
			self.state.held = Some(v4l2_buf.index as usize);

			if !Flags::from(v4l2_buf.flags).contains(Flags::ERROR) {
				break v4l2_buf;
			}
			self.inner.damaged += 1;
			if let Some(deadline) = deadline {
				wait = poll_timeout(deadline.saturating_duration_since(Instant::now()))
					.ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "only damaged frames arrived"))?;
			}
		};

		let inner = &mut *self.inner;
		let buf = inner.arena.get(v4l2_buf.index)?;
		inner.metadata = Metadata {
			bytesused: v4l2_buf.bytesused,
			flags: v4l2_buf.flags.into(),
			field: v4l2_buf.field,
			timestamp: crate::Timestamp {
				sec: v4l2_buf.timestamp.tv_sec,
				usec: v4l2_buf.timestamp.tv_usec as libc::time_t,
			},
			sequence: v4l2_buf.sequence,
		};

		Ok((buf, &inner.metadata))
	}
}

/// Converts what is left of a wait to `poll`'s milliseconds, or `None` once it
/// has run out. Rounds up, so the last partial millisecond sleeps rather than spins.
fn poll_timeout(left: Duration) -> Option<i32> {
	if left.is_zero() {
		return None;
	}
	Some(i32::try_from(left.as_nanos().div_ceil(1_000_000)).unwrap_or(i32::MAX))
}

#[cfg(test)]
mod test;
