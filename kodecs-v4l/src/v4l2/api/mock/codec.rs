//! A fake multi-planar codec, which copies each output buffer to a capture buffer.
//!
//! It keeps its queues, drains, and `poll` the way `v4l2-mem2mem.c` and
//! `videobuf2` do in Linux 7.0. The memory is anonymous, and the driver writes it
//! through its own pointers, so Miri fails a test that lets a slice of a buffer
//! outlive the driver getting it back.

use std::collections::{HashMap, VecDeque};
use std::os::unix::net::UnixStream;

use super::*;
use crate::sys;

/// The bytes the codec puts in a header ahead of its payload.
pub(crate) const HEADER: u8 = 0xee;

pub(crate) struct Codec {
	state: Rc<RefCell<State>>,
	_installed: Installed,
}

#[derive(Default)]
pub(crate) struct State {
	pub(crate) capabilities: u32,
	pub(crate) output: Queue,
	pub(crate) capture: Queue,
	/// Bytes of header ahead of the payload of each capture plane.
	pub(crate) header: u32,
	/// Flags the next frame carries.
	pub(crate) flags: u32,
	/// What the next capture DQBUF does wrong.
	pub(crate) fault: Option<Fault>,
	/// Fails each capture QBUF.
	pub(crate) refuse: bool,
	/// Draining, with output still to code.
	draining: bool,
	/// Drained, so no output is coded until a START.
	stopped: bool,
	/// The `V4L2_EVENT_*` types waiting for a DQEVENT.
	pub(crate) events: VecDeque<u32>,
	pub(crate) controls: HashMap<u32, i32>,
	/// The last S_SELECTION, which G_SELECTION answers.
	pub(crate) selection: Option<v4l2_selection>,
	pub(crate) parm: Option<v4l2_streamparm>,
	/// Every ENCODER_CMD and DECODER_CMD, by request and command.
	pub(crate) commands: Vec<(vidioc::_IOC_TYPE, u32)>,
}

#[derive(Clone, Copy)]
pub(crate) enum Fault {
	/// Names this buffer instead.
	Index(u32),
	/// Says this many bytes were written.
	Used(u32),
}

pub(crate) struct Queue {
	/// Bytes in each plane of a buffer.
	pub(crate) planes: Vec<u32>,
	/// The format set, whose planes the buffers don't follow.
	pub(crate) format: v4l2_pix_format_mplane,
	buffers: Vec<Buffer>,
	pub(crate) streaming: bool,
	pub(crate) queued: VecDeque<u32>,
	done: VecDeque<u32>,
	/// The buffer flagged LAST was dequeued.
	ended: bool,
}

#[derive(Default)]
struct Buffer {
	memory: Vec<*mut u8>,
	used: Vec<u32>,
	timestamp: Option<timeval>,
	flags: u32,
	sequence: u32,
}

impl Default for Queue {
	fn default() -> Self {
		Self {
			planes: vec![4096],
			// SAFETY: the struct is integers, valid as zeros.
			format: v4l2_pix_format_mplane {
				num_planes: 1,
				..unsafe { std::mem::zeroed() }
			},
			buffers: Vec::new(),
			streaming: false,
			queued: VecDeque::new(),
			done: VecDeque::new(),
			ended: false,
		}
	}
}

impl Codec {
	pub(crate) fn new() -> Self {
		let state = Rc::new(RefCell::new(State {
			capabilities: V4L2_CAP_VIDEO_M2M_MPLANE | V4L2_CAP_STREAMING,
			..State::default()
		}));
		Self {
			_installed: install(state.clone()),
			state,
		}
	}

	pub(crate) fn state(&self) -> std::cell::RefMut<'_, State> {
		self.state.borrow_mut()
	}

	/// Opens the codec's node, which is any file descriptor at all.
	pub(crate) fn device(&self) -> Device {
		let (fd, _) = UnixStream::pair().expect("open a socket");
		Device {
			handle: Arc::new(Handle::new(fd.into())),
		}
	}
}

impl Driver for RefCell<State> {
	fn ioctl(&self, request: vidioc::_IOC_TYPE, argp: *mut std::os::raw::c_void) -> io::Result<()> {
		let result = self.borrow_mut().ioctl(request, argp);
		self.borrow_mut().run();
		result
	}

	fn mmap(&self, len: usize, offset: libc::off_t) -> Option<*mut std::os::raw::c_void> {
		// SAFETY: a fresh anonymous mapping, which the arena unmaps.
		let ptr = unsafe {
			libc::mmap(
				std::ptr::null_mut(),
				len,
				libc::PROT_READ | libc::PROT_WRITE,
				libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
				-1,
				0,
			)
		};
		assert_ne!(ptr, libc::MAP_FAILED);
		let [queue, index, plane, _] = (offset as u32).to_le_bytes();
		let mut state = self.borrow_mut();
		let queue = if queue == 1 {
			&mut state.output
		} else {
			&mut state.capture
		};
		assert_eq!(len, queue.planes[usize::from(plane)] as usize);
		let memory = &mut queue.buffers[usize::from(index)].memory;
		assert_eq!(memory.len(), usize::from(plane), "planes map in order, once each");
		memory.push(ptr.cast());
		Some(ptr)
	}

	fn munmap(&self, start: *mut std::os::raw::c_void) {
		let mut state = self.borrow_mut();
		let State { output, capture, .. } = &mut *state;
		for buffer in output.buffers.iter_mut().chain(&mut capture.buffers) {
			buffer.memory.retain(|memory| *memory != start.cast());
		}
	}

	fn poll(&self, events: i16) -> Option<i16> {
		let state = self.borrow();
		let mut revents = 0;
		if events & (libc::POLLIN | libc::POLLOUT) != 0 {
			let idle =
				|queue: &Queue| !queue.streaming || (queue.queued.is_empty() && queue.done.is_empty() && !queue.ended);
			if idle(&state.output) && idle(&state.capture) {
				return Some(libc::POLLERR);
			}
			if !state.output.done.is_empty() {
				revents |= libc::POLLOUT;
			}
			if !state.capture.done.is_empty() || state.capture.ended {
				revents |= libc::POLLIN;
			}
		}
		if !state.events.is_empty() {
			revents |= libc::POLLPRI;
		}
		Some(revents & events)
	}
}

fn errno(errno: i32) -> io::Result<()> {
	Err(io::Error::from_raw_os_error(errno))
}

impl State {
	fn queue(&mut self, typ: u32) -> &mut Queue {
		if typ == v4l2_buf_type_V4L2_BUF_TYPE_VIDEO_OUTPUT_MPLANE {
			&mut self.output
		} else {
			assert_eq!(typ, v4l2_buf_type_V4L2_BUF_TYPE_VIDEO_CAPTURE_MPLANE);
			&mut self.capture
		}
	}

	/// Codes what both queues have buffers for.
	fn run(&mut self) {
		while self.output.streaming && self.capture.streaming && !self.stopped {
			let source = match self.output.queued.front() {
				Some(source) => Some(*source as usize),
				// A drain with nothing left to code still ends with a LAST buffer.
				None if self.draining => None,
				None => return,
			};
			let Some(index) = self.capture.queued.pop_front() else {
				return;
			};
			let frame = &mut self.capture.buffers[index as usize];
			frame.flags = std::mem::take(&mut self.flags);
			frame.used.fill(0);
			if let Some(source) = source {
				self.output.done.push_back(self.output.queued.pop_front().unwrap());
				let source = &mut self.output.buffers[source];
				frame.timestamp = source.timestamp;
				for (plane, (to, len)) in frame.memory.iter().zip(&self.capture.planes).enumerate() {
					let (from, used) = (source.memory[plane], source.used[plane]);
					assert!(self.header + used <= *len);
					// SAFETY: both planes are mapped, hold these bytes, and are the
					// driver's until it gives the buffers back.
					unsafe {
						to.write_bytes(HEADER, self.header as usize);
						to.add(self.header as usize)
							.copy_from_nonoverlapping(from, used as usize);
					}
					frame.used[plane] = self.header + used;
				}
			}
			if self.draining && self.output.queued.is_empty() {
				frame.flags |= Flags::LAST.bits();
				self.draining = false;
				self.stopped = true;
			}
			self.capture.done.push_back(index);
		}
	}

	fn ioctl(&mut self, request: vidioc::_IOC_TYPE, argp: *mut std::os::raw::c_void) -> io::Result<()> {
		// SAFETY for each cast: `ioctl`'s contract: `argp` is the type `request` names.
		match request {
			vidioc::VIDIOC_QUERYCAP => {
				let caps = unsafe { &mut *argp.cast::<v4l2_capability>() };
				caps.capabilities = self.capabilities;
			}
			vidioc::VIDIOC_REQBUFS => {
				let request = unsafe { &mut *argp.cast::<v4l2_requestbuffers>() };
				let queue = self.queue(request.type_);
				assert!(!queue.streaming, "REQBUFS on a queue in use");
				// EBUSY before Linux 4.20.
				let mapped = queue.buffers.iter().any(|buffer| !buffer.memory.is_empty());
				assert!(!mapped, "REQBUFS on mapped buffers");
				let planes = queue.planes.len();
				queue.buffers = (0..request.count)
					.map(|_| Buffer {
						used: vec![0; planes],
						..Buffer::default()
					})
					.collect();
			}
			vidioc::VIDIOC_QUERYBUF => {
				let buf = unsafe { &mut *argp.cast::<v4l2_buffer>() };
				let output = u32::from(buf.type_ == v4l2_buf_type_V4L2_BUF_TYPE_VIDEO_OUTPUT_MPLANE);
				let sizes = &self.queue(buf.type_).planes;
				assert!(sizes.len() <= buf.length as usize);
				buf.length = sizes.len() as u32;
				for (plane, size) in sizes.iter().enumerate() {
					let desc = unsafe { &mut *buf.m.planes.add(plane) };
					desc.length = *size;
					desc.m.mem_offset = u32::from_le_bytes([output as u8, buf.index as u8, plane as u8, 0]);
				}
			}
			vidioc::VIDIOC_QBUF => {
				let buf = unsafe { &mut *argp.cast::<v4l2_buffer>() };
				let output = buf.type_ == v4l2_buf_type_V4L2_BUF_TYPE_VIDEO_OUTPUT_MPLANE;
				if self.refuse && !output {
					return errno(libc::EIO);
				}
				let queue = self.queue(buf.type_);
				assert!(!queue.queued.contains(&buf.index) && !queue.done.contains(&buf.index));
				assert!(queue.planes.len() <= buf.length as usize);
				let buffer = &mut queue.buffers[buf.index as usize];
				assert_eq!(buffer.memory.len(), queue.planes.len(), "queued before it was mapped");
				for (plane, size) in queue.planes.iter().enumerate() {
					let desc = unsafe { &*buf.m.planes.add(plane) };
					assert_eq!(desc.length, *size);
					if desc.bytesused > *size {
						return errno(libc::EINVAL);
					}
					if output {
						buffer.used[plane] = if desc.bytesused == 0 { *size } else { desc.bytesused };
					}
				}
				buffer.timestamp = Some(buf.timestamp);
				queue.queued.push_back(buf.index);
			}
			vidioc::VIDIOC_DQBUF => {
				let buf = unsafe { &mut *argp.cast::<v4l2_buffer>() };
				let capture = buf.type_ == v4l2_buf_type_V4L2_BUF_TYPE_VIDEO_CAPTURE_MPLANE;
				let (header, fault) = match capture {
					true => (self.header, self.fault),
					false => (0, None),
				};
				let queue = self.queue(buf.type_);
				if !queue.streaming {
					return errno(libc::EINVAL);
				}
				if queue.ended {
					return errno(libc::EPIPE);
				}
				let Some(index) = queue.done.pop_front() else {
					return errno(libc::EAGAIN);
				};
				let buffer = &mut queue.buffers[index as usize];
				queue.ended = buffer.flags & Flags::LAST.bits() != 0;
				buf.index = index;
				buf.flags = std::mem::take(&mut buffer.flags) | Flags::TIMESTAMP_COPY.bits();
				buf.timestamp = buffer.timestamp.expect("it was queued");
				buf.sequence = buffer.sequence;
				buf.length = buffer.used.len() as u32;
				for (plane, used) in buffer.used.iter().enumerate() {
					let desc = unsafe { &mut *buf.m.planes.add(plane) };
					desc.bytesused = *used;
					desc.data_offset = header;
				}
				match fault {
					Some(Fault::Index(index)) => buf.index = index,
					Some(Fault::Used(used)) => unsafe { (*buf.m.planes).bytesused = used },
					None => {}
				}
				self.fault = self.fault.filter(|_| !capture);
			}
			vidioc::VIDIOC_STREAMON => {
				let typ = unsafe { *argp.cast::<u32>() };
				self.queue(typ).streaming = true;
			}
			vidioc::VIDIOC_STREAMOFF => {
				let typ = unsafe { *argp.cast::<u32>() };
				let queue = self.queue(typ);
				queue.streaming = false;
				queue.ended = false;
				queue.queued.clear();
				queue.done.clear();
				self.draining = false;
				self.stopped = false;
			}
			vidioc::VIDIOC_ENCODER_CMD | vidioc::VIDIOC_DECODER_CMD => {
				// Both structs start with the command, and share its values.
				let cmd = unsafe { *argp.cast::<u32>() };
				self.commands.push((request, cmd));
				if !(self.output.streaming && self.capture.streaming) {
					return Ok(());
				}
				if cmd == V4L2_ENC_CMD_STOP {
					self.draining = !self.stopped;
				} else if self.draining {
					return errno(libc::EBUSY);
				} else {
					self.stopped = false;
					self.capture.ended = false;
				}
			}
			vidioc::VIDIOC_G_FMT => {
				let format = unsafe { &mut *argp.cast::<sys::v4l2_format>() };
				format.fmt.pix_mp = self.queue(format.type_).format;
			}
			vidioc::VIDIOC_S_FMT => {
				let format = unsafe { &mut *argp.cast::<sys::v4l2_format>() };
				self.queue(format.type_).format = unsafe { format.fmt.pix_mp };
			}
			vidioc::VIDIOC_S_SELECTION => {
				self.selection = Some(unsafe { *argp.cast::<v4l2_selection>() });
			}
			vidioc::VIDIOC_G_SELECTION => {
				let selection = unsafe { &mut *argp.cast::<v4l2_selection>() };
				match self.selection {
					Some(set) => selection.r = set.r,
					None => return errno(libc::EINVAL),
				}
			}
			vidioc::VIDIOC_S_PARM => self.parm = Some(unsafe { *argp.cast::<v4l2_streamparm>() }),
			vidioc::VIDIOC_SUBSCRIBE_EVENT => {}
			vidioc::VIDIOC_DQEVENT => {
				let Some(event) = self.events.pop_front() else {
					return errno(libc::ENOENT);
				};
				unsafe { (*argp.cast::<v4l2_event>()).type_ = event };
			}
			vidioc::VIDIOC_QUERYCTRL => {
				let id = unsafe { (*argp.cast::<v4l2_queryctrl>()).id };
				if !self.controls.contains_key(&id) {
					return errno(libc::EINVAL);
				}
			}
			vidioc::VIDIOC_G_CTRL => {
				let control = unsafe { &mut *argp.cast::<v4l2_control>() };
				match self.controls.get(&control.id) {
					Some(value) => control.value = *value,
					None => return errno(libc::EINVAL),
				}
			}
			vidioc::VIDIOC_S_CTRL => {
				let control = unsafe { *argp.cast::<v4l2_control>() };
				match self.controls.get_mut(&control.id) {
					Some(value) => *value = control.value,
					None => return errno(libc::EINVAL),
				}
			}
			_ => return errno(libc::ENOTTY),
		}
		Ok(())
	}
}
