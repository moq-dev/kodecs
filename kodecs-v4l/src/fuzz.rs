//! Test support, enabled by the `fuzz` feature: the fuzz target body and its seeds.
//!
//! `v4l_driver` runs the crate against a hostile driver, whose every answer comes from the
//! input: how many buffers it grants, the planes, lengths, and mmap offsets it gives them, which
//! buffer it hands back with how many bytes, its formats and rectangles, and which calls fail.
//! The driver keeps its own record of the buffers it holds and where they are mapped, and the
//! body checks the crate against that record after each call.
//!
//! The body lives here rather than in `fuzz/fuzz_targets/` so the tests replay it on stable and
//! under Miri, and so it can reach crate-private state.
//!
//! It tracks the crate's internals, so it can change in any release. See `fuzz/README.md` for the
//! workflow.

use std::cell::{RefCell, RefMut};
use std::collections::VecDeque;
use std::io;
use std::num::NonZeroU32;
use std::os::raw::c_void;
use std::rc::Rc;
use std::time::Duration;

use crate::buffer::Type;
use crate::io::mmap::arena::{Arena, MAX_PLANES};
use crate::io::mmap::Stream;
use crate::m2m::{Component, Decoder, Dequeue, Format, Layout, Queue, Rect};
use crate::sys::*;
use crate::timestamp::Timestamp;
use crate::v4l2::mock::{anonymous, install, node, Driver};
use crate::v4l2::vidioc;
use crate::Device;

/// One fuzz target body: it returns whether the crate accepted what the driver answered.
pub type Target = fn(&[u8]) -> bool;

/// Every target, keyed by the name of its `fuzz_targets/<name>.rs` shim.
pub const TARGETS: &[(&str, Target)] = &[("v4l_driver", v4l_driver)];

const BUFFERS: NonZeroU32 = NonZeroU32::new(4).unwrap();

/// The largest plane the driver maps. It refuses a longer one, as the kernel does one longer than
/// its buffer, so an input can't ask for gigabytes.
const MAX_LEN: usize = 1 << 16;

/// A driver that answers with the input.
///
/// The first byte picks what runs: a format and its layout, one buffer queue call by call, a
/// camera stream, or a decoder's capture queue. The rest is read in order by the driver's answers
/// and the body's choices, until it runs out and every call fails.
///
/// Returns whether a layout was found or a buffer was dequeued.
pub fn v4l_driver(data: &[u8]) -> bool {
	let Some((mode, input)) = data.split_first() else {
		return false;
	};
	let driver = Rc::new(Hostile(RefCell::new(State {
		input: input.iter().copied().collect(),
		..State::default()
	})));
	let installed = install(driver.clone());
	let device = node();
	let accepted = match mode % 4 {
		0 => layout(&device),
		1 => arena(&driver, &device),
		2 => stream(&driver, &device),
		_ => capture(&driver, &device),
	};
	drop(installed);

	let state = driver.state();
	assert!(
		state.buffers.iter().all(|buffer| buffer.planes.is_empty()),
		"a buffer is still mapped"
	);
	assert!(
		!state.requested || state.released,
		"the driver was never asked to free its buffers"
	);
	accepted
}

/// Reads a decoder's format and visible rectangle, and checks the layout made of them.
fn layout(device: &Device) -> bool {
	// Neither says anything to check, but both read what the driver left there.
	let _ = device.query_caps().map(|caps| format!("{caps}"));
	let _ = device.format().map(|format| format!("{format}"));
	let Ok(decoder) = Decoder::new(device) else {
		return false;
	};
	let Ok(format) = decoder.format(Queue::Capture) else {
		return false;
	};
	assert!((1..=MAX_PLANES).contains(&format.planes.len()));
	let Ok(visible) = decoder.visible() else {
		return false;
	};
	let visible = visible.unwrap_or(Rect::new(format.width, format.height));
	let Ok(layout) = Layout::new(&format, visible) else {
		return false;
	};
	check_layout(&format, visible, &layout);
	true
}

/// Checks that the components of the whole picture fit their strides and overlap nowhere, and
/// that `layout` moved each by the crop.
///
/// It works back from the offsets to where the picture starts, where [`Layout::new`] works
/// forward.
fn check_layout(format: &Format, visible: Rect, layout: &Layout) {
	let [left, top, width, height] = [visible.left, visible.top, format.width, format.height].map(u128::from);
	let (chroma_width, chroma_height) = (width.div_ceil(2), height.div_ceil(2));
	// Where the component's picture starts and ends in its plane, for rows of `row` bytes.
	let span = |component: &Component, left: u128, top: u128, row: u128, rows: u128| {
		assert!(component.plane < format.planes.len(), "{component:?} is in no plane");
		let stride = component.stride as u128;
		assert!(stride >= row, "{row}-byte rows overlap in {component:?}");
		let start = (component.offset as u128)
			.checked_sub(top * stride + left)
			.expect("the crop starts before the picture");
		(component.plane, start, start + stride * rows)
	};

	let mut spans = vec![span(&layout.y, left, top, width, height)];
	match &layout.v {
		None => spans.push(span(&layout.u, left, top / 2, chroma_width * 2, chroma_height)),
		Some(v) => {
			spans.push(span(&layout.u, left / 2, top / 2, chroma_width, chroma_height));
			spans.push(span(v, left / 2, top / 2, chroma_width, chroma_height));
		}
	}
	// Each component starts its own plane, or follows the one before.
	let mut end = (0, 0);
	for (plane, start, next) in spans {
		let expected = if plane == end.0 { end.1 } else { 0 };
		assert_eq!(start, expected, "{layout:?} of {format:?}");
		end = (plane, next);
	}
}

/// Calls one [`Arena`] in the order the input picks.
fn arena(driver: &Hostile, device: &Device) -> bool {
	let buf_type = match driver.byte() % 3 {
		0 => Type::Capture,
		1 => Type::CaptureMplane,
		_ => Type::OutputMplane,
	};
	let Ok(mut arena) = Arena::new(&device.handle, buf_type, BUFFERS) else {
		return false;
	};
	assert!(device.handle.claim(buf_type).is_err(), "a queue in use was free");

	let mut accepted = false;
	while !driver.done() {
		let op = driver.byte() % 6;
		// Past the last buffer now and then.
		let index = u32::from(driver.byte()) % (driver.state().buffers.len() as u32 + 2);
		match op {
			0 => {
				let free = driver.free(index);
				let queued = arena.queue(index, &[], Timestamp::default());
				assert!(free || queued.is_err(), "queued buffer {index}, which was not free");
			}
			1 => match arena.dequeue() {
				Ok(dequeued) => {
					let returned = driver.returned();
					assert_eq!(returned.index, dequeued.index);
					for (plane, answer) in returned.planes.iter().enumerate() {
						assert_eq!(dequeued.payload(plane), answer.payload());
					}
					accepted = true;
				}
				Err(_) => assert!(driver.state().returned.is_none(), "a returned buffer was lost"),
			},
			2 => drop(arena.start()),
			3 => drop(arena.stop()),
			4 => drop(arena.queue_free()),
			_ => {
				let planes = arena.planes(index);
				for plane in 0..=planes {
					let expected = driver.plane(index, plane);
					let slice = match buf_type {
						Type::OutputMplane => arena.plane_mut(index, plane).map(|slice| {
							slice[0] = op;
							&*slice
						}),
						_ => arena.plane(index, plane),
					};
					assert_eq!(slice.map(touch), expected);
				}
			}
		}
		let state = driver.state();
		assert_eq!(arena.queued(), state.held.len());
		assert_eq!(arena.is_streaming(), state.streaming);
	}
	accepted
}

/// Reads a camera's frames.
fn stream(driver: &Hostile, device: &Device) -> bool {
	let Ok(mut stream) = Stream::new(device, BUFFERS, Some(Duration::ZERO)) else {
		return false;
	};
	let mut accepted = false;
	while !driver.done() {
		let Ok((frame, _)) = stream.next_frame() else {
			// A refused frame's buffer is the driver's again after the next call.
			driver.state().returned = None;
			continue;
		};
		let returned = driver.returned();
		let (ptr, len) = driver.plane(returned.index, 0).expect("a frame of a buffer in use");
		// A frame without a size is as long as the format says.
		match returned.planes[0].used as usize {
			0 => assert!(frame.len() <= len),
			used => assert_eq!(frame.len(), used),
		}
		if !frame.is_empty() {
			assert_eq!(touch(frame).0, ptr);
		}
		accepted = true;
	}
	accepted
}

/// Reads a decoder's pictures.
fn capture(driver: &Hostile, device: &Device) -> bool {
	let Ok(mut capture) = Decoder::new(device).and_then(|decoder| decoder.capture(BUFFERS)) else {
		return false;
	};
	if capture.start().is_err() {
		return false;
	}
	let mut accepted = false;
	while !driver.done() {
		let Ok(Dequeue::Frame(frame)) = capture.dequeue() else {
			driver.state().returned = None;
			continue;
		};
		let returned = driver.returned();
		for (plane, answer) in returned.planes.iter().enumerate().take(frame.planes()) {
			let (ptr, len) = driver.plane(returned.index, plane).expect("a frame of a buffer in use");
			let payload = frame.plane(plane).expect("a plane of the frame");
			assert_eq!(payload.len(), answer.payload().len());
			assert!(answer.payload().end <= len);
			if !payload.is_empty() {
				assert_eq!(touch(payload).0, ptr.wrapping_add(answer.payload().start));
			}
		}
		assert!(frame.plane(frame.planes()).is_none());
		accepted = true;
	}
	accepted
}

/// Reads both ends of `slice`, returning where it is.
fn touch(slice: &[u8]) -> (*const u8, usize) {
	std::hint::black_box((slice.first(), slice.last()));
	(slice.as_ptr(), slice.len())
}

/// The driver [`v4l_driver`] describes, with one queue.
struct Hostile(RefCell<State>);

#[derive(Default)]
struct State {
	input: VecDeque<u8>,
	/// Buffers were granted.
	requested: bool,
	/// It was asked to free them.
	released: bool,
	streaming: bool,
	buffers: Vec<Buffer>,
	/// The planes a QUERYBUF described that nothing has mapped yet.
	unmapped: VecDeque<(u32, u32)>,
	/// The buffers the driver may read and write.
	held: Vec<u32>,
	/// The held buffer the last DQBUF gave back, until the body takes it.
	returned: Option<Returned>,
}

#[derive(Default)]
struct Buffer {
	/// Where each plane is mapped, and its length.
	planes: Vec<(*mut u8, usize)>,
}

struct Returned {
	index: u32,
	planes: [Answer; MAX_PLANES],
}

/// What a DQBUF said about one plane.
#[derive(Default, Clone, Copy)]
struct Answer {
	used: u32,
	offset: u32,
}

impl Answer {
	/// The bytes past the header, none of a header that says it is longer than both.
	fn payload(self) -> std::ops::Range<usize> {
		self.offset.min(self.used) as usize..self.used as usize
	}
}

impl State {
	/// The next byte, or zero past the end.
	fn byte(&mut self) -> u8 {
		self.input.pop_front().unwrap_or_default()
	}

	/// A code or flags, which may set any bit.
	fn word(&mut self) -> u32 {
		u32::from_le_bytes(std::array::from_fn(|_| self.byte()))
	}

	/// A size: a byte counts 64s, which gives plausible ones, unless it is 255, which a whole word
	/// follows.
	fn size(&mut self) -> u32 {
		match self.byte() {
			u8::MAX => self.word(),
			byte => u32::from(byte) * 64,
		}
	}

	/// Whether the next call fails, and how. Every call does once the input is out, which ends each
	/// loop that would retry one.
	fn status(&mut self) -> io::Result<()> {
		let errno = match self.input.pop_front() {
			None => libc::ENODEV,
			Some(250) => libc::EIO,
			Some(251) => libc::EINVAL,
			Some(252) => libc::ENOTTY,
			Some(253) => libc::EPIPE,
			Some(254) => libc::EAGAIN,
			Some(255) => libc::EINTR,
			Some(_) => return Ok(()),
		};
		Err(io::Error::from_raw_os_error(errno))
	}

	/// Checks what the crate asks of a buffer queue against what the driver knows of it.
	///
	/// # Safety
	///
	/// As [`v4l2::ioctl`](crate::v4l2::ioctl)'s.
	unsafe fn check(&mut self, request: vidioc::_IOC_TYPE, argp: *mut c_void) {
		match request {
			vidioc::VIDIOC_REQBUFS => {
				let mapped = self.buffers.iter().any(|buffer| !buffer.planes.is_empty());
				assert!(!mapped, "REQBUFS on mapped buffers");
				// SAFETY: the caller's.
				self.released |= unsafe { (*argp.cast::<v4l2_requestbuffers>()).count } == 0;
			}
			vidioc::VIDIOC_QBUF => {
				// SAFETY: the caller's.
				let buf = unsafe { &*argp.cast::<v4l2_buffer>() };
				assert!(!self.held.contains(&buf.index), "buffer {} was queued twice", buf.index);
				let buffer = &self.buffers[buf.index as usize];
				if multiplanar(buf.type_) {
					assert!(buffer.planes.len() <= buf.length as usize);
					for (plane, (_, len)) in buffer.planes.iter().enumerate() {
						// SAFETY: a multi-planar buffer points at `length` planes.
						let desc = unsafe { &*buf.m.planes.add(plane) };
						assert_eq!(desc.length as usize, *len);
					}
				}
			}
			_ => {}
		}
	}

	/// Answers `request`.
	///
	/// # Safety
	///
	/// As [`v4l2::ioctl`](crate::v4l2::ioctl)'s.
	unsafe fn answer(&mut self, request: vidioc::_IOC_TYPE, argp: *mut c_void) -> io::Result<()> {
		// SAFETY for each cast: the caller's: `argp` is the type `request` names.
		match request {
			vidioc::VIDIOC_QUERYCAP => {
				let caps = unsafe { &mut *argp.cast::<v4l2_capability>() };
				caps.card = std::array::from_fn(|_| self.byte());
				caps.version = self.word();
				// Anything without these is refused before it answers anything else.
				caps.capabilities = V4L2_CAP_VIDEO_M2M_MPLANE | V4L2_CAP_STREAMING;
			}
			vidioc::VIDIOC_G_FMT => {
				let format = unsafe { &mut *argp.cast::<v4l2_format>() };
				if multiplanar(format.type_) {
					format.fmt.pix_mp = self.pix_mp();
				} else {
					// SAFETY: `v4l2_pix_format` is integers, valid as zeros.
					let mut pix: v4l2_pix_format = unsafe { std::mem::zeroed() };
					pix.width = self.size();
					pix.height = self.size();
					pix.pixelformat = self.word();
					pix.bytesperline = self.size();
					pix.sizeimage = self.size();
					pix.colorspace = self.size();
					pix.field = self.size();
					format.fmt.pix = pix;
				}
			}
			vidioc::VIDIOC_ENUM_FMT => {
				let desc = unsafe { &mut *argp.cast::<v4l2_fmtdesc>() };
				desc.pixelformat = self.word();
				desc.flags = self.word();
			}
			vidioc::VIDIOC_G_SELECTION => {
				let selection = unsafe { &mut *argp.cast::<v4l2_selection>() };
				selection.r = v4l2_rect {
					left: self.size() as i32,
					top: self.size() as i32,
					width: self.size(),
					height: self.size(),
				};
			}
			vidioc::VIDIOC_REQBUFS => {
				let request = unsafe { &mut *argp.cast::<v4l2_requestbuffers>() };
				if request.count != 0 {
					request.count = match self.byte() {
						u8::MAX => self.word(),
						byte => byte.into(),
					};
					self.requested = true;
				}
			}
			vidioc::VIDIOC_QUERYBUF => {
				let buf = unsafe { &mut *argp.cast::<v4l2_buffer>() };
				assert_eq!(buf.index as usize, self.buffers.len(), "buffers are mapped in order");
				self.buffers.push(Buffer::default());
				self.unmapped.clear();
				if multiplanar(buf.type_) {
					buf.length = self.byte().into();
					for plane in 0..MAX_PLANES.min(buf.length as usize) {
						let (length, offset) = (self.size(), self.word());
						// SAFETY: the buffer points at `MAX_PLANES` planes.
						let desc = unsafe { &mut *buf.m.planes.add(plane) };
						desc.length = length;
						desc.m.mem_offset = offset;
						self.unmapped.push_back((length, offset));
					}
				} else {
					buf.length = self.size();
					let offset = self.word();
					buf.m.offset = offset;
					self.unmapped.push_back((buf.length, offset));
				}
			}
			vidioc::VIDIOC_QBUF => {
				let buf = unsafe { &*argp.cast::<v4l2_buffer>() };
				self.held.push(buf.index);
			}
			vidioc::VIDIOC_DQBUF => unsafe { self.dequeue(&mut *argp.cast()) },
			vidioc::VIDIOC_SUBSCRIBE_EVENT => {}
			vidioc::VIDIOC_STREAMON => self.streaming = true,
			vidioc::VIDIOC_STREAMOFF => {
				self.streaming = false;
				self.held.clear();
			}
			_ => return Err(io::Error::from_raw_os_error(libc::ENOTTY)),
		}
		Ok(())
	}

	fn pix_mp(&mut self) -> v4l2_pix_format_mplane {
		// SAFETY: the struct is integers, valid as zeros.
		let mut pix: v4l2_pix_format_mplane = unsafe { std::mem::zeroed() };
		pix.width = self.size();
		pix.height = self.size();
		pix.pixelformat = self.word();
		pix.num_planes = self.byte();
		let mut planes = pix.plane_fmt;
		for plane in planes.iter_mut().take(pix.num_planes.into()) {
			plane.bytesperline = self.size();
			plane.sizeimage = self.size();
		}
		pix.plane_fmt = planes;
		pix.field = self.byte().into();
		pix.colorspace = self.byte().into();
		pix.__bindgen_anon_1.ycbcr_enc = self.byte();
		pix.quantization = self.byte();
		pix.xfer_func = self.byte();
		pix
	}

	/// Names a buffer, held or not, after writing every one the driver holds.
	///
	/// # Safety
	///
	/// A multi-planar `buf` must point at `MAX_PLANES` planes.
	unsafe fn dequeue(&mut self, buf: &mut v4l2_buffer) {
		for index in &self.held {
			for (memory, len) in &self.buffers[*index as usize].planes {
				// SAFETY: the plane is mapped this long, never empty, and the driver's while held.
				unsafe {
					memory.write(1);
					memory.add(len - 1).write(1);
				}
			}
		}

		buf.index = match self.byte() {
			u8::MAX => self.word(),
			byte => match self.held.len() {
				0 => byte.into(),
				held => self.held[usize::from(byte) % held],
			},
		};
		buf.flags = self.word();
		buf.sequence = self.byte().into();
		buf.timestamp.tv_sec = self.size() as _;
		buf.timestamp.tv_usec = self.size() as _;
		let mut planes = [Answer::default(); MAX_PLANES];
		if multiplanar(buf.type_) {
			let mapped = self
				.buffers
				.get(buf.index as usize)
				.map_or(0, |buffer| buffer.planes.len());
			// How many the buffer has is settled, whatever this says.
			buf.length = self.byte().into();
			for (plane, answer) in planes.iter_mut().enumerate().take(mapped) {
				*answer = Answer {
					used: self.size(),
					offset: self.size(),
				};
				// SAFETY: the caller's.
				let desc = unsafe { &mut *buf.m.planes.add(plane) };
				desc.bytesused = answer.used;
				desc.data_offset = answer.offset;
			}
		} else {
			planes[0].used = self.size();
			buf.bytesused = planes[0].used;
		}

		if let Some(at) = self.held.iter().position(|index| *index == buf.index) {
			self.held.remove(at);
			self.returned = Some(Returned {
				index: buf.index,
				planes,
			});
		}
	}
}

fn multiplanar(buf_type: u32) -> bool {
	buf_type == Type::CaptureMplane as u32 || buf_type == Type::OutputMplane as u32
}

impl Hostile {
	fn state(&self) -> RefMut<'_, State> {
		self.0.borrow_mut()
	}

	fn byte(&self) -> u8 {
		self.state().byte()
	}

	/// Whether the input is out.
	fn done(&self) -> bool {
		self.state().input.is_empty()
	}

	/// Whether buffer `index` exists and is userspace's.
	fn free(&self, index: u32) -> bool {
		let state = self.state();
		(index as usize) < state.buffers.len() && !state.held.contains(&index)
	}

	/// Where a plane is mapped, and its length, or `None` if userspace may not read it.
	fn plane(&self, index: u32, plane: usize) -> Option<(*const u8, usize)> {
		if !self.free(index) {
			return None;
		}
		let state = self.state();
		let (ptr, len) = state.buffers[index as usize].planes.get(plane)?;
		Some((ptr.cast_const(), *len))
	}

	/// Takes what the last DQBUF gave back.
	fn returned(&self) -> Returned {
		self.state()
			.returned
			.take()
			.expect("the driver returned no buffer it held")
	}
}

impl Driver for Hostile {
	fn ioctl(&self, request: vidioc::_IOC_TYPE, argp: *mut c_void) -> io::Result<()> {
		let mut state = self.state();
		// SAFETY: `argp` is the type `request` names, by `v4l2::ioctl`'s contract.
		unsafe {
			state.check(request, argp);
			state.status()?;
			state.answer(request, argp)
		}
	}

	fn mmap(&self, len: usize, offset: libc::off_t) -> io::Result<*mut c_void> {
		let mut state = self.state();
		let (length, cookie) = state
			.unmapped
			.pop_front()
			.expect("mapped a plane no QUERYBUF described");
		assert_eq!((len as u64, offset as u64), (length.into(), cookie.into()));
		// The kernel takes no empty mapping either.
		if !(1..=MAX_LEN).contains(&len) {
			return Err(io::Error::from_raw_os_error(libc::EINVAL));
		}
		let ptr = anonymous(len)?;
		let buffer = state.buffers.last_mut().expect("mapped a plane of no buffer");
		buffer.planes.push((ptr.cast(), len));
		Ok(ptr)
	}

	fn munmap(&self, start: *mut c_void) {
		let mut state = self.state();
		let mut planes = state.buffers.iter_mut().map(|buffer| &mut buffer.planes);
		let found = planes.any(|planes| {
			let at = planes.iter().position(|(ptr, _)| *ptr == start.cast());
			at.map(|at| planes.remove(at)).is_some()
		});
		assert!(found, "unmapped what was not mapped");
	}

	fn poll(&self, events: i16) -> i16 {
		// Zero ends the wait, which has no time to spend.
		if self.byte() == u8::MAX {
			0
		} else {
			events
		}
	}
}

/// One starting input for the fuzzer.
pub struct Seed {
	/// The [`TARGETS`] entry it is for.
	pub target: &'static str,
	/// The input.
	pub data: Vec<u8>,
}

/// Inputs in which the driver behaves, so the fuzzer starts from accepted answers.
pub fn seeds() -> Vec<Seed> {
	/// A call succeeds.
	const OK: u8 = 0;
	/// A QUERYCAP does, with an empty `card` and `version`.
	const CAPS: [u8; 1 + 32 + 4] = [OK; 1 + 32 + 4];
	let mut inputs = Vec::new();

	// A 128x64 picture of each format, whole and cropped.
	for (fourcc, planes) in [
		(b"NV12", &[(2, 192)][..]),
		(b"NV12", &[(2, 128), (2, 64)]),
		(b"NM12", &[(3, 192), (3, 96)]),
		(b"YU12", &[(2, 192)]),
		(b"YM12", &[(2, 128), (1, 32), (1, 32)]),
	] {
		for visible in [[0, 0, 2, 1], [1, 0, 1, 1]] {
			let mut input = vec![0];
			// A QUERYCAP and a single-planar G_FMT.
			input.extend(CAPS);
			input.extend([OK, 2, 1]);
			input.extend(b"YUYV");
			input.extend([4, 128, 8, 1]);
			// Opening the decoder, then its G_FMT and G_SELECTION.
			input.extend(CAPS);
			input.push(OK);
			input.extend([OK, 2, 1]);
			input.extend(fourcc);
			input.push(planes.len() as u8);
			for (stride, size) in planes {
				input.extend([*stride, *size]);
			}
			input.extend([1, 3, 1, 2, 1]);
			input.push(OK);
			input.extend(visible);
			inputs.push(input);
		}
	}

	// The answers to `count` QUERYBUFs of `planes` planes of 256 bytes; a single-planar buffer
	// doesn't count its one.
	let query = |input: &mut Vec<u8>, count: u8, planes: Option<u8>| {
		input.extend([OK, count]);
		for index in 0..count {
			input.push(OK);
			input.extend(planes);
			for plane in 0..planes.unwrap_or(1) {
				input.extend([4, 0, index, plane, 0]);
			}
		}
	};
	// A DQBUF's index, flags, sequence, and timestamp.
	let dequeued = |input: &mut Vec<u8>| input.extend([OK, 0, 0, 0, 0, 0, 1, 2, 3]);

	for (kind, planes) in [(0, None), (1, Some(2)), (2, Some(3))] {
		let mut input = vec![1, kind];
		query(&mut input, 2, planes);
		// Each operation and its buffer: look at one, queue both, start, dequeue one, look at it, stop.
		input.extend([5, 0, 0, 0, OK, 0, 1, OK, 2, 0, OK, 1, 0]);
		dequeued(&mut input);
		if let Some(planes) = planes {
			input.push(planes);
			(0..planes).for_each(|_| input.extend([3, 1]));
		} else {
			input.push(3);
		}
		input.extend([5, 0, 3, 0, OK]);
		inputs.push(input);
	}

	let mut input = vec![2];
	query(&mut input, 2, None);
	// The format, and the only one listed.
	input.extend([OK, 2, 1]);
	input.extend(b"YUYV");
	input.extend([4, 4, 8, 1, OK]);
	input.extend(b"YUYV");
	input.extend([0; 4]);
	// Two QBUFs and a STREAMON, then a poll and a frame, one without a size, each requeued.
	input.extend([OK; 3]);
	for used in [3, 0] {
		input.push(0);
		dequeued(&mut input);
		input.extend([used, OK]);
	}
	inputs.push(input);

	let mut input = vec![3];
	input.extend(CAPS);
	input.push(OK);
	query(&mut input, 2, Some(2));
	input.extend([OK; 3]);
	for _ in 0..2 {
		dequeued(&mut input);
		input.extend([2, 3, 1, 4, 0, OK]);
	}
	inputs.push(input);

	inputs
		.into_iter()
		.map(|data| Seed {
			target: "v4l_driver",
			data,
		})
		.collect()
}

#[cfg(test)]
mod test;
