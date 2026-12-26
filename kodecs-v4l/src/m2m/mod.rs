//! Memory-to-memory hardware codecs, which most ARM boards have.
//!
//! One node has two queues, named from the driver's side: [`Output`] feeds the
//! codec, and [`Capture`] hands back what it made. An [`Encoder`] or [`Decoder`]
//! negotiates each queue's format and opens it. The driver picks the final format,
//! so check it, and use [`Layout`] to find the samples of a raw picture.
//!
//! Only stateful codecs, which parse the stream themselves, on nodes with the
//! multi-planar API, as every such codec in Linux has.
//!
//! This is tested against the kernel's virtual codec, `vicodec`. **No hardware
//! codec has been verified yet.** `vicodec` keeps each picture in one plane with no
//! header, always at the top left corner, and has no bitrate or keyframe control;
//! those paths are tested against a mock, and headers and separate planes also
//! against the kernel's virtual camera, `vivid`.
//!
//! # Encoding
//!
//! ```no_run
//! use std::num::NonZeroU32;
//! use std::time::Duration;
//!
//! use kodecs_v4l::m2m::{Dequeue, Encoder, Layout, Ready, Rect, Request, Queue};
//! use kodecs_v4l::{control, Device, FourCC, Timestamp};
//!
//! let device = Device::new(11)?;
//! let encoder = Encoder::new(&device)?;
//! device.set_control(control::BITRATE, 3_000_000)?;
//!
//! // The coded queue first: setting it may change the raw one.
//! let coded = Request { size: Some(1 << 20), ..Request::new(1920, 1080, FourCC::new(b"H264")) };
//! encoder.set_format(Queue::Capture, &coded)?;
//! use kodecs_v4l::m2m::{Color, ColorSpace, Encoding, Quantization, Transfer};
//! use kodecs_v4l::format::Code;
//! let color = Color {
//!     space: ColorSpace::Bt709,
//!     encoding: Encoding::Bt709,
//!     transfer: Transfer::Bt709,
//!     quantization: Quantization::Limited,
//! };
//! let request = Request { color: Some(color), ..Request::new(1920, 1080, FourCC::new(b"NV12")) };
//! let raw = encoder.set_format(Queue::Output, &request)?;
//! if raw.color.space != Code::Known(color.space) {
//!     println!("Driver selected {:?}", raw.color.space);
//! }
//! // The driver may have rounded 1080 up to 1088.
//! let visible = encoder.set_crop(Rect::new(1920, 1080))?;
//! let layout = Layout::new(&raw, visible)?;
//!
//! let mut output = encoder.output(NonZeroU32::new(4).unwrap())?;
//! let mut capture = encoder.capture(NonZeroU32::new(4).unwrap())?;
//!
//! let mut buffer = output.buffer().expect("every buffer is free");
//! let luma = buffer.plane_mut(layout.y.plane).expect("the layout's own plane");
//! // Copy the picture in here, one row every `layout.y.stride` bytes.
//! luma[layout.y.offset] = 16;
//! let used: Vec<_> = raw.planes.iter().map(|plane| plane.size as usize).collect();
//! buffer.queue(&used, Timestamp::default())?;
//!
//! output.start()?;
//! capture.start()?;
//! encoder.drain()?;
//! loop {
//!     while output.reclaim()?.is_some() {}
//!     match capture.dequeue()? {
//!         Dequeue::Frame(frame) => println!("{} coded bytes", frame.plane(0).unwrap().len()),
//!         Dequeue::Empty => {
//!             encoder.wait(Ready::CAPTURE, Duration::from_secs(1))?;
//!         }
//!         Dequeue::Ended => break,
//!     }
//! }
//! encoder.resume()?;
//! # Ok::<(), std::io::Error>(())
//! ```
//!
//! # Decoding
//!
//! Set the coded format, then open and start the output queue. The decoder reads
//! the picture size from the stream, so the capture queue comes later:
//!
//! 1. Queue coded frames until [`Decoder::take_source_change`] returns true.
//! 2. Read or set the capture format, then [`Decoder::visible`] for the picture
//!    inside it.
//! 3. Open [`Decoder::capture`] with a few buffers more than
//!    [`MIN_BUFFERS_FOR_CAPTURE`](crate::control::MIN_BUFFERS_FOR_CAPTURE), and start it.
//!
//! A later source change means a new size: dequeue until [`Dequeue::Ended`], drop
//! the capture queue, and repeat from step 2.

use std::iter::FusedIterator;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};
use std::{io, mem, thread};

use bitflags::bitflags;

use crate::buffer::Type;
use crate::capability::{self, Capabilities};
use crate::device::{Device, Handle};
use crate::format::description::{self, Description};
use crate::sys::*;
use crate::v4l2::{self, vidioc};
use crate::Fraction;

mod format;
pub use crate::format::{ColorSpace, Encoding, Quantization, Transfer};
pub use format::{Color, Format, Plane, Rect, Request};

mod layout;
pub use layout::{Component, Layout};

mod queue;
pub use queue::{Capture, Dequeue, Frame, Output, OutputBuffer};

/// One of a codec's two queues, named from the driver's side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Queue {
	/// What feeds the codec: raw pictures to an encoder, coded frames to a decoder
	Output,
	/// What the codec makes: coded frames from an encoder, pictures from a decoder
	Capture,
}

impl Queue {
	fn buf_type(self) -> Type {
		match self {
			Queue::Output => Type::OutputMplane,
			Queue::Capture => Type::CaptureMplane,
		}
	}
}

bitflags! {
	/// What `wait` waits for, and what it found.
	#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
	pub struct Ready: u8 {
		/// [`Capture::dequeue`] has something to return
		const CAPTURE = 1 << 0;
		/// [`Output::reclaim`] has a buffer to return
		const OUTPUT = 1 << 1;
		/// [`Decoder::take_source_change`] has something to report
		const SOURCE_CHANGE = 1 << 2;
	}
}

impl Ready {
	const POLL: [(Ready, i16); 3] = [
		(Ready::CAPTURE, libc::POLLIN),
		(Ready::OUTPUT, libc::POLLOUT),
		(Ready::SOURCE_CHANGE, libc::POLLPRI),
	];

	fn to_poll(self) -> i16 {
		Self::POLL
			.into_iter()
			.filter(|(ready, _)| self.contains(*ready))
			.fold(0, |events, (_, event)| events | event)
	}

	fn from_poll(revents: i16) -> Self {
		Self::POLL
			.into_iter()
			.filter(|(_, event)| revents & event != 0)
			.map(|(ready, _)| ready)
			.collect()
	}
}

/// Lists the formats one of `device`'s queues offers, read and ended as in
/// [`Device::formats`].
///
/// This is how to find a codec: node numbers differ between boards, but only an
/// H.264 encoder takes raw pictures on its output queue and offers `H264` on its
/// capture queue. A decoder offers fewer capture formats once it knows the stream.
pub fn formats(device: &Device, queue: Queue) -> impl FusedIterator<Item = io::Result<Description>> + '_ {
	description::list(queue.buf_type(), |desc| {
		// SAFETY: the fd is open while `device` lives, and ENUM_FMT reads and
		// writes one `v4l2_fmtdesc`.
		unsafe { v4l2::ioctl(device.handle.fd(), vidioc::VIDIOC_ENUM_FMT, (&raw mut *desc).cast()) }
	})
}

/// A hardware encoder, which turns raw pictures into a coded stream.
///
/// It shares its [`Device`]'s file descriptor, as do the queues it opens.
pub struct Encoder {
	codec: Codec,
}

/// A hardware decoder, which turns a coded stream into raw pictures.
///
/// It shares its [`Device`]'s file descriptor, as do the queues it opens.
pub struct Decoder {
	codec: Codec,
}

impl Encoder {
	/// Uses `device` as an encoder, failing with [`io::ErrorKind::Unsupported`]
	/// unless it is a multi-planar memory-to-memory node.
	///
	/// That says nothing about what it encodes; see [`formats`].
	pub fn new(device: &Device) -> io::Result<Self> {
		Ok(Self {
			codec: Codec::new(device)?,
		})
	}

	/// Returns a queue's format (`VIDIOC_G_FMT`).
	pub fn format(&self, queue: Queue) -> io::Result<Format> {
		self.codec.format(queue)
	}

	/// Asks for a queue format and returns the one the driver chose
	/// (`VIDIOC_S_FMT`), before opening the queue.
	///
	/// Set the capture queue's first, as that may change the output queue's.
	pub fn set_format(&self, queue: Queue, request: &Request) -> io::Result<Format> {
		self.codec.set_format(queue, request)
	}

	/// Encodes only the `visible` part of each raw picture, returning what the
	/// driver settled on (`VIDIOC_S_SELECTION`).
	///
	/// Set it after the output format whenever the driver made that larger than the
	/// picture, or the padding is encoded too: 1080 rows commonly become 1088.
	pub fn set_crop(&self, visible: Rect) -> io::Result<Rect> {
		let mut selection = selection(Queue::Output, V4L2_SEL_TGT_CROP);
		selection.r = visible.to_raw()?;
		// SAFETY: the fd is open while `self` lives, and S_SELECTION reads and
		// writes one `v4l2_selection`.
		unsafe { self.codec.ioctl(vidioc::VIDIOC_S_SELECTION, &mut selection)? };
		Rect::from_raw(selection.r)
	}

	/// Says how long each picture lasts, which the encoder needs to hold a bitrate,
	/// and returns what the driver settled on (`VIDIOC_S_PARM`).
	///
	/// Some drivers have no such setting, and fail with `ENOTTY`.
	pub fn set_frame_interval(&self, interval: Fraction) -> io::Result<Fraction> {
		// SAFETY: `v4l2_streamparm` is integers, valid as zeros.
		let mut parm: v4l2_streamparm = unsafe { mem::zeroed() };
		parm.type_ = Queue::Output.buf_type() as u32;
		parm.parm.output.timeperframe = interval.to_raw();
		// SAFETY: the fd is open while `self` lives, and S_PARM reads and writes one
		// `v4l2_streamparm`, whose `output` an output type uses.
		unsafe {
			self.codec.ioctl(vidioc::VIDIOC_S_PARM, &mut parm)?;
			Ok(Fraction::from_raw(parm.parm.output.timeperframe))
		}
	}

	/// Opens the queue that takes raw pictures, with about `buffers` buffers
	/// (`VIDIOC_REQBUFS`).
	///
	/// It fails with [`io::ErrorKind::ResourceBusy`] while another is open on this
	/// device. [`start`](Output::start) it once a picture is queued:
	/// `bcm2835-codec` needs that.
	pub fn output(&self, buffers: NonZeroU32) -> io::Result<Output> {
		Output::new(&self.codec.handle, buffers)
	}

	/// Opens the queue that returns coded frames, as in [`output`](Self::output).
	pub fn capture(&self, buffers: NonZeroU32) -> io::Result<Capture> {
		Capture::new(&self.codec.handle, buffers)
	}

	/// Waits up to `timeout` for any of `interest`, returning which came, or none.
	///
	/// While neither queue has a buffer, nothing can come and this takes the whole
	/// `timeout`. A device that is gone fails with `ENODEV`.
	pub fn wait(&self, interest: Ready, timeout: Duration) -> io::Result<Ready> {
		self.codec.wait(interest, timeout)
	}

	/// Tells the encoder to finish every picture queued so far
	/// (`V4L2_ENC_CMD_STOP`), with both queues started.
	///
	/// Keep reclaiming and dequeueing until [`Dequeue::Ended`]. Then
	/// [`resume`](Self::resume), as the encoder reads no more pictures before that.
	/// Some drivers have no such command, and fail.
	pub fn drain(&self) -> io::Result<()> {
		self.command(V4L2_ENC_CMD_STOP)
	}

	/// Carries on after a drain, with the stream as it was (`V4L2_ENC_CMD_START`).
	///
	/// It fails with [`io::ErrorKind::ResourceBusy`] before the drain has ended;
	/// stop both queues to abandon one.
	pub fn resume(&self) -> io::Result<()> {
		self.command(V4L2_ENC_CMD_START)
	}

	fn command(&self, cmd: u32) -> io::Result<()> {
		// SAFETY: `v4l2_encoder_cmd` is integers, valid as zeros.
		let mut desc: v4l2_encoder_cmd = unsafe { mem::zeroed() };
		desc.cmd = cmd;
		// SAFETY: ENCODER_CMD reads and writes one `v4l2_encoder_cmd`.
		unsafe { self.codec.ioctl(vidioc::VIDIOC_ENCODER_CMD, &mut desc) }
	}
}

impl Decoder {
	/// Uses `device` as a decoder, and subscribes to its source changes
	/// (`VIDIOC_SUBSCRIBE_EVENT`).
	///
	/// It fails with [`io::ErrorKind::Unsupported`] unless `device` is a
	/// multi-planar memory-to-memory node, and with
	/// [`io::ErrorKind::InvalidInput`] on an encoder or a stateless decoder, which
	/// have no source changes. That says nothing about what it decodes; see
	/// [`formats`].
	pub fn new(device: &Device) -> io::Result<Self> {
		let codec = Codec::new(device)?;
		let mut subscription = v4l2_event_subscription {
			type_: V4L2_EVENT_SOURCE_CHANGE,
			// SAFETY: `v4l2_event_subscription` is integers, valid as zeros.
			..unsafe { mem::zeroed() }
		};
		// SAFETY: SUBSCRIBE_EVENT reads one `v4l2_event_subscription`.
		unsafe { codec.ioctl(vidioc::VIDIOC_SUBSCRIBE_EVENT, &mut subscription)? };
		Ok(Self { codec })
	}

	/// Returns a queue's format (`VIDIOC_G_FMT`). The capture queue's describes the
	/// stream once the decoder reports a source change.
	pub fn format(&self, queue: Queue) -> io::Result<Format> {
		self.codec.format(queue)
	}

	/// Asks for a queue format and returns the one the driver chose
	/// (`VIDIOC_S_FMT`), before opening the queue.
	///
	/// Set the capture queue's only to replace a raw format you can't read, with
	/// one [`formats`] lists after the source change.
	pub fn set_format(&self, queue: Queue, request: &Request) -> io::Result<Format> {
		self.codec.set_format(queue, request)
	}

	/// Returns the part of each decoded buffer that is the picture
	/// (`VIDIOC_G_SELECTION`), or `None` from a driver that doesn't say, which
	/// means all of it.
	///
	/// Read it after the capture format is settled, as setting that resets it.
	pub fn visible(&self) -> io::Result<Option<Rect>> {
		let mut selection = selection(Queue::Capture, V4L2_SEL_TGT_COMPOSE);
		// SAFETY: G_SELECTION reads and writes one `v4l2_selection`.
		match unsafe { self.codec.ioctl(vidioc::VIDIOC_G_SELECTION, &mut selection) } {
			Ok(()) if selection.r.width == 0 || selection.r.height == 0 => Ok(None),
			Ok(()) => Rect::from_raw(selection.r).map(Some),
			// EINVAL for an unknown target, or ENOTTY without any.
			Err(err) if matches!(err.raw_os_error(), Some(libc::EINVAL | libc::ENOTTY)) => Ok(None),
			Err(err) => Err(err),
		}
	}

	/// Whether the decoder found a new picture size since the last call
	/// (`VIDIOC_DQEVENT`), as it does at the start of each stream.
	pub fn take_source_change(&self) -> io::Result<bool> {
		let mut changed = false;
		loop {
			// SAFETY: `v4l2_event` is integers and a union of them, valid as zeros.
			let mut event: v4l2_event = unsafe { mem::zeroed() };
			// SAFETY: DQEVENT writes one `v4l2_event`.
			match unsafe { self.codec.ioctl(vidioc::VIDIOC_DQEVENT, &mut event) } {
				Ok(()) => changed |= event.type_ == V4L2_EVENT_SOURCE_CHANGE,
				Err(err) if err.raw_os_error() == Some(libc::ENOENT) => return Ok(changed),
				Err(err) => return Err(err),
			}
		}
	}

	/// Opens the queue that takes coded frames, with about `buffers` buffers
	/// (`VIDIOC_REQBUFS`).
	///
	/// It fails with [`io::ErrorKind::ResourceBusy`] while another is open on this
	/// device. [`start`](Output::start) it right away, as the decoder reads the
	/// picture size from it.
	pub fn output(&self, buffers: NonZeroU32) -> io::Result<Output> {
		Output::new(&self.codec.handle, buffers)
	}

	/// Opens the queue that returns pictures, as in [`output`](Self::output), after
	/// a source change.
	pub fn capture(&self, buffers: NonZeroU32) -> io::Result<Capture> {
		Capture::new(&self.codec.handle, buffers)
	}

	/// Waits up to `timeout` for any of `interest`, returning which came, or none.
	///
	/// While neither queue has a buffer, only a source change can come. A device
	/// that is gone fails with `ENODEV`.
	pub fn wait(&self, interest: Ready, timeout: Duration) -> io::Result<Ready> {
		self.codec.wait(interest, timeout)
	}

	/// Tells the decoder to finish every coded frame queued so far
	/// (`V4L2_DEC_CMD_STOP`), with both queues started.
	///
	/// Keep reclaiming and dequeueing until [`Dequeue::Ended`]. Then
	/// [`resume`](Self::resume), as the decoder reads no more frames before that. A
	/// source change can end the pictures early: replace the capture queue, resume,
	/// and drain again.
	pub fn drain(&self) -> io::Result<()> {
		self.command(V4L2_DEC_CMD_STOP)
	}

	/// Carries on after a drain, with the stream as it was (`V4L2_DEC_CMD_START`).
	///
	/// It fails with [`io::ErrorKind::ResourceBusy`] before the drain has ended;
	/// stop both queues to abandon one.
	pub fn resume(&self) -> io::Result<()> {
		self.command(V4L2_DEC_CMD_START)
	}

	fn command(&self, cmd: u32) -> io::Result<()> {
		// SAFETY: `v4l2_decoder_cmd` is integers and a union of them, valid as zeros.
		let mut desc: v4l2_decoder_cmd = unsafe { mem::zeroed() };
		desc.cmd = cmd;
		// SAFETY: DECODER_CMD reads and writes one `v4l2_decoder_cmd`.
		unsafe { self.codec.ioctl(vidioc::VIDIOC_DECODER_CMD, &mut desc) }
	}
}

/// What an [`Encoder`] and a [`Decoder`] share.
struct Codec {
	handle: Arc<Handle>,
}

impl Codec {
	fn new(device: &Device) -> io::Result<Self> {
		let Capabilities { card, capabilities, .. } = device.query_caps()?;
		let needed = capability::Flags::VIDEO_M2M_MPLANE | capability::Flags::STREAMING;
		if !capabilities.contains(needed) {
			return Err(io::Error::new(
				io::ErrorKind::Unsupported,
				format!("{card} is not a multi-planar memory-to-memory node: {capabilities}"),
			));
		}
		Ok(Self {
			handle: device.handle.clone(),
		})
	}

	/// # Safety
	///
	/// `T` must be what `request` reads and writes, holding no pointer.
	unsafe fn ioctl<T>(&self, request: vidioc::_IOC_TYPE, arg: &mut T) -> io::Result<()> {
		// SAFETY: the fd is open while `self` lives, and the caller vouches for `arg`.
		unsafe { v4l2::ioctl(self.handle.fd(), request, (&raw mut *arg).cast()) }
	}

	fn format(&self, queue: Queue) -> io::Result<Format> {
		// SAFETY: a multi-planar type uses `pix_mp`.
		Format::from_raw(unsafe { &self.raw_format(queue)?.fmt.pix_mp })
	}

	fn set_format(&self, queue: Queue, request: &Request) -> io::Result<Format> {
		let mut format = self.raw_format(queue)?;
		// SAFETY: a multi-planar type uses `pix_mp`.
		request.apply(unsafe { &mut format.fmt.pix_mp });
		// SAFETY: S_FMT reads and writes one `v4l2_format`, whose `pix_mp` holds no
		// pointer.
		unsafe { self.ioctl(vidioc::VIDIOC_S_FMT, &mut format)? };
		// SAFETY: as above.
		Format::from_raw(unsafe { &format.fmt.pix_mp })
	}

	fn raw_format(&self, queue: Queue) -> io::Result<v4l2_format> {
		// SAFETY: all-zero is a valid `v4l2_format`, its pointers null.
		let mut format: v4l2_format = unsafe { mem::zeroed() };
		format.type_ = queue.buf_type() as u32;
		// SAFETY: G_FMT reads and writes one `v4l2_format`.
		unsafe { self.ioctl(vidioc::VIDIOC_G_FMT, &mut format)? };
		Ok(format)
	}

	fn wait(&self, interest: Ready, timeout: Duration) -> io::Result<Ready> {
		// A deadline past what the clock can hold never comes.
		let deadline = Instant::now().checked_add(timeout);
		wait(
			interest,
			|events| self.handle.poll(events, deadline),
			|| thread::sleep(deadline.map_or(timeout, |deadline| deadline.saturating_duration_since(Instant::now()))),
		)
	}
}

/// Waits for `interest` with `poll`, which takes and returns a `libc::POLL*`
/// mask, zero once the time is up. `sleep` waits out what is left of that time.
fn wait(interest: Ready, mut poll: impl FnMut(i16) -> io::Result<i16>, sleep: impl FnOnce()) -> io::Result<Ready> {
	let events = interest.to_poll();
	// The kernel answers POLLERR at once, every time, while neither queue has a
	// buffer. That is no failure, but taking it for readiness would spin, so ask
	// again for only an event, which can still come. Most drivers check the queues
	// only when asked about them; sleep when one answers POLLERR even so.
	for events in [events, events & libc::POLLPRI] {
		let revents = poll(events)?;
		// How the kernel reports a node that was unregistered.
		if revents & (libc::POLLHUP | libc::POLLNVAL) != 0 {
			return Err(io::Error::from_raw_os_error(libc::ENODEV));
		}
		let ready = Ready::from_poll(revents) & interest;
		if revents == 0 || !ready.is_empty() {
			return Ok(ready);
		}
	}
	sleep();
	Ok(Ready::empty())
}

/// An empty selection of `target` on `queue`.
///
/// Its buffer type is the single-planar one, which Linux requires before 4.13 and
/// takes on multi-planar queues since.
fn selection(queue: Queue, target: u32) -> v4l2_selection {
	v4l2_selection {
		type_: match queue {
			Queue::Output => v4l2_buf_type_V4L2_BUF_TYPE_VIDEO_OUTPUT,
			Queue::Capture => v4l2_buf_type_V4L2_BUF_TYPE_VIDEO_CAPTURE,
		},
		target,
		// SAFETY: `v4l2_selection` is integers, valid as zeros.
		..unsafe { mem::zeroed() }
	}
}

#[cfg(test)]
mod test;
