use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs::File;
use std::io;
use std::os::fd::FromRawFd;
use std::os::unix::fs::FileExt;
use std::rc::Rc;
use std::sync::Arc;

use super::vidioc;
use crate::buffer::Flags;
use crate::device::{Device, Handle};
use crate::format::{description, Format, FourCC};
use crate::sys::*;

pub(crate) const BUFFER_LEN: u32 = 4096;

/// The camera's image size, less than a whole buffer.
pub(crate) const IMAGE_LEN: u32 = 4000;

/// Far more frames than any test reads, so a stream that ignores its deadline
/// fails instead of hanging.
const MAX_FRAMES: u32 = 1_000_000;

/// A fake kernel for this thread's V4L2 calls.
pub(crate) trait Driver {
	fn ioctl(&self, request: vidioc::_IOC_TYPE, argp: *mut std::os::raw::c_void) -> io::Result<()>;

	/// The buffer plane at `offset`, or `None` to map the file descriptor.
	fn mmap(&self, _len: usize, _offset: libc::off_t) -> Option<*mut std::os::raw::c_void> {
		None
	}

	/// Hears of each plane before it is unmapped.
	fn munmap(&self, _start: *mut std::os::raw::c_void) {}

	/// What `poll` reports, zero if the wait times out, or `None` to poll the file
	/// descriptor.
	fn poll(&self, _events: i16) -> Option<i16> {
		None
	}
}

thread_local! {
	/// The driver answering this thread's calls, if any.
	static DRIVER: RefCell<Option<Rc<dyn Driver>>> = const { RefCell::new(None) };
}

/// Has `driver` answer this thread's calls until the guard drops.
pub(crate) fn install(driver: Rc<dyn Driver>) -> Installed {
	let prior = DRIVER.replace(Some(driver));
	assert!(prior.is_none(), "one driver per thread");
	Installed
}

pub(crate) struct Installed;

impl Drop for Installed {
	fn drop(&mut self) {
		DRIVER.set(None);
	}
}

/// Each answers from this thread's driver, or `None` without one.
pub(super) fn call(request: vidioc::_IOC_TYPE, argp: *mut std::os::raw::c_void) -> Option<io::Result<()>> {
	Some(DRIVER.with_borrow(Clone::clone)?.ioctl(request, argp))
}

pub(super) fn mmap(len: usize, offset: libc::off_t) -> Option<*mut std::os::raw::c_void> {
	DRIVER.with_borrow(Clone::clone)?.mmap(len, offset)
}

pub(super) fn munmap(start: *mut std::os::raw::c_void) {
	if let Some(driver) = DRIVER.with_borrow(Clone::clone) {
		driver.munmap(start);
	}
}

pub(crate) fn poll(events: i16) -> Option<i16> {
	DRIVER.with_borrow(Clone::clone)?.poll(events)
}

pub(crate) mod codec;

/// A fake capture driver that answers every V4L2 ioctl on the thread that made
/// it until it drops.
///
/// Its node is a memfd, which maps like device buffers and always polls
/// readable, so a frame is ready whenever a buffer is queued.
pub(crate) struct Camera {
	state: Rc<RefCell<State>>,
	_installed: Installed,
}

impl Driver for RefCell<State> {
	fn ioctl(&self, request: vidioc::_IOC_TYPE, argp: *mut std::os::raw::c_void) -> io::Result<()> {
		self.borrow_mut().ioctl(request, argp)
	}
}

struct State {
	memory: File,
	buffers: u32,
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
		// SAFETY: the name is a NUL-terminated literal.
		let fd = unsafe { libc::memfd_create(c"kodecs-v4l-camera".as_ptr(), libc::MFD_CLOEXEC) };
		assert!(fd >= 0, "memfd_create: {}", io::Error::last_os_error());
		let state = Rc::new(RefCell::new(State {
			// SAFETY: memfd_create just returned this fd, and nothing else owns it.
			memory: unsafe { File::from_raw_fd(fd) },
			buffers: 0,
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
		let fd = self.state.borrow().memory.try_clone().expect("dup the memfd");
		Device {
			handle: Arc::new(Handle::new(fd.into())),
		}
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
	fn ioctl(&mut self, request: vidioc::_IOC_TYPE, argp: *mut std::os::raw::c_void) -> io::Result<()> {
		let errno = |errno| Err(io::Error::from_raw_os_error(errno));
		match request {
			vidioc::VIDIOC_REQBUFS => {
				// SAFETY: `ioctl`'s contract: `argp` is the type `request` names.
				let request = unsafe { &mut *argp.cast::<v4l2_requestbuffers>() };
				assert!(!self.streaming && self.queued.is_empty(), "REQBUFS on a queue in use");
				self.buffers = request.count;
				self.memory.set_len(u64::from(self.buffers) * u64::from(BUFFER_LEN))?;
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
				if buf.index >= self.buffers || self.queued.contains(&buf.index) {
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
				let frame = [self.sequence as u8; BUFFER_LEN as usize];
				self.memory
					.write_all_at(&frame, u64::from(index) * u64::from(BUFFER_LEN))?;
				self.sequence += 1;
			}
			_ => return errno(libc::ENOTTY),
		}
		Ok(())
	}
}
