//! A fake single-planar camera.

use std::collections::VecDeque;

use super::*;
use crate::buffer::Flags;
use crate::format::{description, Format, FourCC};
use crate::sys::*;

pub(crate) const BUFFER_LEN: u32 = 4096;

/// The camera's image size, less than a whole buffer.
pub(crate) const IMAGE_LEN: u32 = 4000;

/// Far more frames than any test reads, so a stream that ignores its deadline
/// fails instead of hanging.
const MAX_FRAMES: u32 = 1_000_000;

/// A fake capture driver that answers every V4L2 ioctl on the thread that made
/// it until it drops.
///
/// It always polls readable, so a frame is ready whenever a buffer is queued.
pub(crate) struct Camera {
	state: Rc<RefCell<State>>,
	_installed: Installed,
}

impl Driver for RefCell<State> {
	fn ioctl(&self, request: vidioc::_IOC_TYPE, argp: *mut c_void) -> io::Result<()> {
		self.borrow_mut().ioctl(request, argp)
	}

	fn mmap(&self, len: usize, offset: libc::off_t) -> io::Result<*mut c_void> {
		assert_eq!(len, BUFFER_LEN as usize);
		let ptr = anonymous(len)?;
		let prior = self.borrow_mut().memory[offset as usize / len].replace(ptr.cast());
		assert!(prior.is_none(), "each buffer maps once");
		Ok(ptr)
	}

	fn munmap(&self, start: *mut c_void) {
		for memory in &mut self.borrow_mut().memory {
			if *memory == Some(start.cast()) {
				*memory = None;
			}
		}
	}

	fn poll(&self, events: i16) -> i16 {
		events & libc::POLLIN
	}
}

struct State {
	/// Where each buffer is mapped.
	memory: Vec<Option<*mut u8>>,
	streaming: bool,
	queued: VecDeque<u32>,
	/// How many of the next frames arrive damaged.
	damaged: usize,
	sequence: u32,
	/// The size each frame reports.
	bytesused: u32,
	/// The current format's `V4L2_FMT_FLAG_*` bits, or `None` if the camera
	/// can't list formats.
	format_flags: Option<u32>,
	/// Whether STREAMON fails.
	stuck: bool,
}

impl Camera {
	pub(crate) fn new() -> Self {
		let state = Rc::new(RefCell::new(State {
			memory: Vec::new(),
			streaming: false,
			queued: VecDeque::new(),
			damaged: 0,
			sequence: 0,
			bytesused: IMAGE_LEN,
			format_flags: Some(0),
			stuck: false,
		}));
		Self {
			_installed: install(state.clone()),
			state,
		}
	}

	/// Opens the camera's node.
	pub(crate) fn device(&self) -> Device {
		node()
	}

	/// Flags the next `frames` frames as damaged, and those after as good.
	pub(crate) fn damage(&self, frames: usize) {
		self.state.borrow_mut().damaged = frames;
	}

	/// Reports `bytesused` as the size of each later frame.
	pub(crate) fn report(&self, bytesused: u32) {
		self.state.borrow_mut().bytesused = bytesused;
	}

	/// Describes the current format with `flags`, or fails to with `None`.
	pub(crate) fn describe(&self, flags: Option<u32>) {
		self.state.borrow_mut().format_flags = flags;
	}

	/// Makes each later STREAMON fail with `EIO`, or succeed again.
	pub(crate) fn stick(&self, stuck: bool) {
		self.state.borrow_mut().stuck = stuck;
	}
}

impl State {
	fn ioctl(&mut self, request: vidioc::_IOC_TYPE, argp: *mut c_void) -> io::Result<()> {
		let errno = |errno| Err(io::Error::from_raw_os_error(errno));
		match request {
			vidioc::VIDIOC_REQBUFS => {
				// SAFETY: `ioctl`'s contract: `argp` is the type `request` names.
				let request = unsafe { &mut *argp.cast::<v4l2_requestbuffers>() };
				assert!(!self.streaming && self.queued.is_empty(), "REQBUFS on a queue in use");
				assert!(self.memory.iter().all(Option::is_none), "REQBUFS on mapped buffers");
				self.memory = vec![None; request.count as usize];
			}
			vidioc::VIDIOC_G_FMT => {
				// SAFETY: as for REQBUFS.
				let format = unsafe { &mut *argp.cast::<v4l2_format>() };
				let mut capture = Format::new(50, 40, FourCC::new(b"YUYV"));
				capture.size = IMAGE_LEN;
				format.fmt.pix = capture.to_raw();
			}
			vidioc::VIDIOC_ENUM_FMT => {
				// SAFETY: as for REQBUFS.
				let desc = unsafe { &mut *argp.cast::<v4l2_fmtdesc>() };
				let Some(flags) = self.format_flags else {
					return errno(libc::ENOTTY);
				};
				// The current format is second, after one of the opposite kind.
				(desc.pixelformat, desc.flags) = match desc.index {
					0 => (
						FourCC::new(b"ELSE").into(),
						flags ^ description::Flags::COMPRESSED.bits(),
					),
					1 => (FourCC::new(b"YUYV").into(), flags),
					_ => return errno(libc::EINVAL),
				};
			}
			vidioc::VIDIOC_STREAMON if self.stuck => return errno(libc::EIO),
			vidioc::VIDIOC_STREAMON => self.streaming = true,
			vidioc::VIDIOC_STREAMOFF => {
				self.streaming = false;
				self.queued.clear();
			}
			vidioc::VIDIOC_QUERYBUF => {
				// SAFETY: as for REQBUFS.
				let buf = unsafe { &mut *argp.cast::<v4l2_buffer>() };
				buf.length = BUFFER_LEN;
				buf.m.offset = buf.index * BUFFER_LEN;
			}
			vidioc::VIDIOC_QBUF => {
				// SAFETY: as for REQBUFS.
				let buf = unsafe { &mut *argp.cast::<v4l2_buffer>() };
				if buf.index as usize >= self.memory.len() || self.queued.contains(&buf.index) {
					return errno(libc::EINVAL);
				}
				self.queued.push_back(buf.index);
			}
			vidioc::VIDIOC_DQBUF => {
				if !self.streaming {
					return errno(libc::EINVAL);
				}
				let Some(index) = self.queued.pop_front() else {
					return errno(libc::EAGAIN);
				};
				assert!(self.sequence < MAX_FRAMES, "the stream never stopped reading");
				// SAFETY: as for REQBUFS.
				let buf = unsafe { &mut *argp.cast::<v4l2_buffer>() };
				buf.index = index;
				buf.bytesused = self.bytesused;
				buf.sequence = self.sequence;
				buf.flags = Flags::TIMESTAMP_MONOTONIC.bits();
				if self.damaged > 0 {
					self.damaged -= 1;
					buf.flags |= Flags::ERROR.bits();
				}
				let memory = self.memory[index as usize].expect("queued before it was mapped");
				// SAFETY: the buffer is mapped this long, and was the driver's until now.
				unsafe { memory.write_bytes(self.sequence as u8, BUFFER_LEN as usize) };
				self.sequence += 1;
			}
			_ => return errno(libc::ENOTTY),
		}
		Ok(())
	}
}
