use std::time::Duration;
use std::{io, mem, sync::Arc};

use crate::buffer::{Metadata, Type};
use crate::device::{Device, Handle};
use crate::io::mmap::arena::Arena;
use crate::io::traits::{CaptureStream, Stream as StreamTrait};
use crate::io::State;
use crate::memory::Memory;
use crate::sys::*;
use crate::v4l2;

/// Stream of mapped buffers
///
/// An arena instance is used internally for buffer handling.
pub struct Stream {
	handle: Arc<Handle>,
	arena: Arena,
	arena_index: usize,
	buf_type: Type,
	metadata: Metadata,
	timeout: Option<i32>,
	state: State,
}

impl Stream {
	/// Allocates memory-mapped capture buffers on the device.
	pub fn with_buffers(dev: &Device, buf_type: Type, buf_count: u32) -> io::Result<Self> {
		let mut arena = Arena::new(dev.handle(), buf_type);
		if arena.allocate(buf_count)? == 0 {
			return Err(io::Error::new(
				io::ErrorKind::InvalidInput,
				"the driver granted no buffers",
			));
		}

		Ok(Stream {
			handle: dev.handle(),
			arena,
			arena_index: 0,
			buf_type,
			metadata: Metadata::default(),
			timeout: None,
			state: State::Stopped,
		})
	}

	/// Sets a timeout of the v4l file handle.
	pub fn set_timeout(&mut self, duration: Duration) {
		self.timeout = Some(crate::io::timeout_ms(duration));
	}

	fn buffer_desc(&self) -> v4l2_buffer {
		v4l2_buffer {
			type_: self.buf_type as u32,
			memory: Memory::Mmap as u32,
			..unsafe { mem::zeroed() }
		}
	}
}

impl Drop for Stream {
	fn drop(&mut self) {
		// Fails once the device is gone (ENODEV), which stops the queue anyway.
		let _ = self.stop();
	}
}

impl StreamTrait for Stream {
	type Item = [u8];

	fn start(&mut self) -> io::Result<()> {
		unsafe {
			let mut typ = self.buf_type as u32;
			v4l2::ioctl(
				self.handle.fd(),
				v4l2::vidioc::VIDIOC_STREAMON,
				&mut typ as *mut _ as *mut std::os::raw::c_void,
			)?;
		}

		// STREAMON on a streaming queue does nothing, and leaves a dequeued
		// buffer with userspace.
		if let State::Stopped = self.state {
			self.state = State::Started;
		}
		Ok(())
	}

	fn stop(&mut self) -> io::Result<()> {
		unsafe {
			let mut typ = self.buf_type as u32;
			v4l2::ioctl(
				self.handle.fd(),
				v4l2::vidioc::VIDIOC_STREAMOFF,
				&mut typ as *mut _ as *mut std::os::raw::c_void,
			)?;
		}

		self.state = State::Stopped;
		Ok(())
	}
}

impl<'b> CaptureStream<'b> for Stream {
	fn queue(&mut self, index: usize) -> io::Result<()> {
		let mut v4l2_buf = v4l2_buffer {
			index: index as u32,
			..self.buffer_desc()
		};

		unsafe {
			v4l2::ioctl(
				self.handle.fd(),
				v4l2::vidioc::VIDIOC_QBUF,
				&mut v4l2_buf as *mut _ as *mut std::os::raw::c_void,
			)?;
		}

		Ok(())
	}

	fn dequeue(&mut self) -> io::Result<usize> {
		let mut v4l2_buf = self.buffer_desc();

		if self.handle.poll(libc::POLLIN, self.timeout.unwrap_or(-1))? == 0 {
			return Err(io::Error::new(io::ErrorKind::TimedOut, "VIDIOC_DQBUF"));
		}

		unsafe {
			v4l2::ioctl(
				self.handle.fd(),
				v4l2::vidioc::VIDIOC_DQBUF,
				&mut v4l2_buf as *mut _ as *mut std::os::raw::c_void,
			)?;
		}
		self.arena_index = v4l2_buf.index as usize;
		if let State::Streaming { held } = &mut self.state {
			*held = true;
		}

		self.metadata = Metadata {
			bytesused: v4l2_buf.bytesused,
			flags: v4l2_buf.flags.into(),
			field: v4l2_buf.field,
			timestamp: crate::Timestamp {
				sec: v4l2_buf.timestamp.tv_sec,
				usec: v4l2_buf.timestamp.tv_usec as libc::time_t,
			},
			sequence: v4l2_buf.sequence,
		};

		Ok(self.arena_index)
	}

	fn next(&'b mut self) -> io::Result<(&'b Self::Item, &'b Metadata)> {
		match self.state {
			State::Stopped | State::Started => {
				// Hand the driver every buffer once per start, however it started. A
				// start that fails partway hands back what it queued, which STREAMOFF
				// does even on a queue that never streamed, so the next call starts
				// from the same place rather than queueing a buffer twice.
				let started = (0..self.arena.len())
					.try_for_each(|index| CaptureStream::queue(self, index))
					.and_then(|()| self.start());
				if let Err(err) = started {
					// The start's error is the one the caller needs; a STREAMOFF that
					// also fails leaves buffers queued, which the retry reports.
					let _ = self.stop();
					return Err(err);
				}
				self.state = State::Streaming { held: false };
			}
			State::Streaming { held: true } => {
				// After a timed-out dequeue the driver already holds every buffer, and
				// queueing one twice fails with EINVAL.
				CaptureStream::queue(self, self.arena_index)?;
				self.state = State::Streaming { held: false };
			}
			State::Streaming { held: false } => {}
		}

		self.arena_index = CaptureStream::dequeue(self)?;

		// The index used to access the buffer elements is given to us by v4l2, so we assume it
		// will always be valid.
		let bytes = self.arena.get(self.arena_index);
		Ok((bytes, &self.metadata))
	}
}

#[cfg(test)]
mod tests {
	use std::time::Duration;

	use super::*;
	use crate::capability::Flags;

	/// Against the kernel's `vivid` virtual driver, which nightly loads with
	/// `modprobe vivid`; run with `just v4l2`.
	mod vivid {
		use super::*;

		const FRAMES: usize = 8;

		fn stream(device: &Device, buf_type: Type) -> Stream {
			let mut stream = Stream::with_buffers(device, buf_type, 4).expect("allocate buffers");
			stream.set_timeout(Duration::from_secs(2));
			stream
		}

		fn capture(stream: &mut Stream) {
			for _ in 0..FRAMES {
				let (buf, meta) = CaptureStream::next(stream).expect("capture a frame");
				assert!(meta.bytesused > 0 && buf.len() >= meta.bytesused as usize);
			}
		}

		#[test]
		#[ignore = "requires the vivid kernel module (`sudo modprobe vivid`)"]
		fn capture_streams_however_it_starts() {
			let device = crate::io::vivid_node(Flags::VIDEO_CAPTURE);
			let mut stream = stream(&device, Type::VideoCapture);
			capture(&mut stream);
			stream.stop().expect("stop");
			stream.start().expect("start");
			capture(&mut stream);
		}

		/// A wait shorter than a frame makes most dequeues fail; a retry must
		/// neither queue a buffer twice (EINVAL) nor lose one.
		#[test]
		#[ignore = "requires the vivid kernel module (`sudo modprobe vivid`)"]
		fn capture_retries_a_timed_out_dequeue() {
			let device = crate::io::vivid_node(Flags::VIDEO_CAPTURE);
			let mut stream = stream(&device, Type::VideoCapture);
			stream.set_timeout(Duration::from_millis(1));
			let (mut frames, mut timeouts) = (0, 0);
			while frames < FRAMES {
				match CaptureStream::next(&mut stream) {
					Ok(_) => frames += 1,
					Err(err) if err.kind() == io::ErrorKind::TimedOut => timeouts += 1,
					Err(err) => panic!("after {frames} frames and {timeouts} timeouts: {err}"),
				}
			}
			assert!(timeouts > 0, "no dequeue timed out, so no retry was exercised");
		}
	}
}
