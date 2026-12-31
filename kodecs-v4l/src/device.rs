use std::iter::FusedIterator;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use std::{io, mem};

use crate::buffer;
use crate::capability::Capabilities;
use crate::control::{Control, Value};
use crate::format::description::{self, Description};
use crate::format::{Format, FourCC};
use crate::frameinterval::{self, FrameIntervalEnum};
use crate::framesize::{self, FrameSizeEnum};
use crate::parameters::Parameters;
use crate::sys::*;
use crate::v4l2;

/// An open V4L2 device node.
///
/// It shares its file descriptor with each stream and codec opened on it, so the
/// node closes only once all of them have dropped too.
pub struct Device {
	pub(crate) handle: Arc<Handle>,
}

impl Device {
	/// Opens `/dev/video{index}`.
	pub fn new(index: usize) -> io::Result<Self> {
		Self::with_path(format!("/dev/video{index}"))
	}

	/// Opens the device node at `path`, such as `/dev/video0`, for reading and
	/// writing without blocking.
	pub fn with_path<P: AsRef<Path>>(path: P) -> io::Result<Self> {
		// std adds O_CLOEXEC, so a spawned child never inherits the device.
		let file = std::fs::OpenOptions::new()
			.read(true)
			.write(true)
			.custom_flags(libc::O_NONBLOCK)
			.open(path)?;
		Ok(Device {
			handle: Arc::new(Handle::new(file.into())),
		})
	}

	/// Queries the node's driver, name, and capabilities (`VIDIOC_QUERYCAP`).
	pub fn query_caps(&self) -> io::Result<Capabilities> {
		// SAFETY: all-zero is a valid `v4l2_capability`, the fd is open while
		// `self` lives, and QUERYCAP writes one `v4l2_capability`.
		unsafe {
			let mut v4l2_caps: v4l2_capability = mem::zeroed();
			v4l2::ioctl(
				self.handle.fd(),
				v4l2::vidioc::VIDIOC_QUERYCAP,
				&mut v4l2_caps as *mut _ as *mut std::os::raw::c_void,
			)?;

			Ok(Capabilities::from_raw(v4l2_caps))
		}
	}

	/// Returns the capture format in use (`VIDIOC_G_FMT`).
	pub fn format(&self) -> io::Result<Format> {
		// SAFETY: all-zero is a valid `v4l2_format` (its pointers null), G_FMT
		// reads and writes one, and for a capture type it fills `pix`.
		unsafe {
			let mut fmt: v4l2_format = mem::zeroed();
			fmt.type_ = buffer::Type::Capture as u32;
			v4l2::ioctl(self.handle.fd(), v4l2::vidioc::VIDIOC_G_FMT, (&raw mut fmt).cast())?;
			Ok(Format::from_raw(fmt.fmt.pix))
		}
	}

	/// Requests a capture format and returns the one the driver applied
	/// (`VIDIOC_S_FMT`). The driver chooses colorimetry and field order. Read
	/// them with [`Format::color`] and [`Format::field`], even when reusing
	/// a previously negotiated format as the request.
	///
	/// The driver adjusts an unsupported request to the closest format it
	/// supports rather than failing, so check the result. Most drivers refuse
	/// (`EBUSY`) while a [`Stream`](crate::io::mmap::Stream) is open, so set the
	/// format before opening one.
	///
	/// ```no_run
	/// use kodecs_v4l::format::{Code, Field, Format, FourCC};
	/// use kodecs_v4l::{Device, m2m};
	///
	/// let request = Format::new(640, 480, FourCC::new(b"MJPG"));
	/// let actual = Device::new(0)?.set_format(&request)?;
	/// if actual.field() == Code::Known(Field::None) {
	///     println!("Progressive frames");
	/// }
	/// match actual.color().quantization {
	///     Code::Default => println!("Use the default range for this format"),
	///     Code::Known(m2m::Quantization::Full) => println!("Full range"),
	///     Code::Known(range) => println!("Range {range:?}"),
	///     Code::Unknown(code) => println!("Unrecognized range {code}"),
	/// }
	/// # Ok::<(), std::io::Error>(())
	/// ```
	pub fn set_format(&self, format: &Format) -> io::Result<Format> {
		// SAFETY: as in `format`, with S_FMT.
		unsafe {
			let mut fmt: v4l2_format = mem::zeroed();
			fmt.type_ = buffer::Type::Capture as u32;
			fmt.fmt.pix = format.to_raw();
			v4l2::ioctl(self.handle.fd(), v4l2::vidioc::VIDIOC_S_FMT, (&raw mut fmt).cast())?;
			Ok(Format::from_raw(fmt.fmt.pix))
		}
	}

	/// Returns the capture parameters in use, such as the frame interval
	/// (`VIDIOC_G_PARM`).
	pub fn params(&self) -> io::Result<Parameters> {
		// SAFETY: `v4l2_streamparm` is integers, valid as zeros; G_PARM reads
		// and writes one, and for a capture type it fills `capture`.
		unsafe {
			let mut parm: v4l2_streamparm = mem::zeroed();
			parm.type_ = buffer::Type::Capture as u32;
			v4l2::ioctl(self.handle.fd(), v4l2::vidioc::VIDIOC_G_PARM, (&raw mut parm).cast())?;
			Ok(Parameters::from_raw(parm.parm.capture))
		}
	}

	/// Requests capture parameters (`VIDIOC_S_PARM`) and returns those the
	/// driver applied, read back after setting.
	pub fn set_params(&self, params: &Parameters) -> io::Result<Parameters> {
		// SAFETY: as in `params`, with S_PARM. Zeroing first initializes the
		// union bytes past `capture`, which the kernel copies in too.
		unsafe {
			let mut parm: v4l2_streamparm = mem::zeroed();
			parm.type_ = buffer::Type::Capture as u32;
			parm.parm.capture = params.to_raw();
			v4l2::ioctl(self.handle.fd(), v4l2::vidioc::VIDIOC_S_PARM, (&raw mut parm).cast())?;
		}
		self.params()
	}

	/// Whether the driver has `control`, and hasn't disabled it (`VIDIOC_QUERYCTRL`).
	///
	/// It may still refuse a value, or refuse any while busy.
	pub fn has_control<T: Value>(&self, control: Control<T>) -> io::Result<bool> {
		let mut query = v4l2_queryctrl {
			id: control.id,
			// SAFETY: `v4l2_queryctrl` is integers, valid as zeros.
			..unsafe { mem::zeroed() }
		};
		// SAFETY: the fd is open while `self` lives, and QUERYCTRL reads and writes
		// one `v4l2_queryctrl`.
		match unsafe {
			v4l2::ioctl(
				self.handle.fd(),
				v4l2::vidioc::VIDIOC_QUERYCTRL,
				(&raw mut query).cast(),
			)
		} {
			Ok(()) => Ok(query.flags & V4L2_CTRL_FLAG_DISABLED == 0),
			// EINVAL without the control, or ENOTTY without any.
			Err(err) if matches!(err.raw_os_error(), Some(libc::EINVAL | libc::ENOTTY)) => Ok(false),
			Err(err) => Err(err),
		}
	}

	/// Returns the value of `control` (`VIDIOC_G_CTRL`), failing with
	/// [`io::ErrorKind::InvalidData`] on a menu entry this crate doesn't name.
	pub fn control<T: Value>(&self, control: Control<T>) -> io::Result<T> {
		let mut desc = v4l2_control {
			id: control.id,
			value: 0,
		};
		// SAFETY: the fd is open while `self` lives, and G_CTRL reads and writes one
		// `v4l2_control`.
		unsafe { v4l2::ioctl(self.handle.fd(), v4l2::vidioc::VIDIOC_G_CTRL, (&raw mut desc).cast())? };
		T::from_raw(desc.value).ok_or_else(|| {
			io::Error::new(
				io::ErrorKind::InvalidData,
				format!("the driver set control {:#x} to unknown value {}", desc.id, desc.value),
			)
		})
	}

	/// Sets `control` to `value` (`VIDIOC_S_CTRL`).
	///
	/// A driver may take the closest value it supports rather than fail, which
	/// [`control`](Self::control) then returns.
	///
	/// ```no_run
	/// use kodecs_v4l::{control, Device};
	///
	/// let device = Device::new(11)?;
	/// device.set_control(control::BITRATE, 3_000_000)?;
	/// device.set_control(control::FORCE_KEY_FRAME, ())?;
	/// # Ok::<(), std::io::Error>(())
	/// ```
	pub fn set_control<T: Value>(&self, control: Control<T>, value: T) -> io::Result<()> {
		let mut desc = v4l2_control {
			id: control.id,
			value: value.into_raw(),
		};
		// SAFETY: as in `control`, with S_CTRL.
		unsafe { v4l2::ioctl(self.handle.fd(), v4l2::vidioc::VIDIOC_S_CTRL, (&raw mut desc).cast()) }
	}

	/// Lists the capture formats the device offers, in the
	/// driver's order (`VIDIOC_ENUM_FMT`).
	///
	/// Each step asks the driver for one entry, so stopping early skips the
	/// rest. An error is the last item, including the one that cuts off a
	/// faulty driver whose list never ends.
	///
	/// ```no_run
	/// use kodecs_v4l::{Device, FourCC};
	///
	/// let device = Device::new(0)?;
	/// for format in device.formats() {
	///     let format = format?;
	///     if format.fourcc == FourCC::new(b"YUYV") {
	///         println!("{}", format.description);
	///         break;
	///     }
	/// }
	/// # Ok::<(), std::io::Error>(())
	/// ```
	pub fn formats(&self) -> impl FusedIterator<Item = io::Result<Description>> + '_ {
		description::list(buffer::Type::Capture, |desc| {
			// SAFETY: the fd is open while `self` lives, and ENUM_FMT reads and
			// writes one `v4l2_fmtdesc`.
			unsafe { v4l2::ioctl(self.handle.fd(), v4l2::vidioc::VIDIOC_ENUM_FMT, (&raw mut *desc).cast()) }
		})
	}

	/// Lists the frame sizes the driver supports for `fourcc`
	/// (`VIDIOC_ENUM_FRAMESIZES`), read and ended as in
	/// [`formats`](Self::formats).
	///
	/// A format the device doesn't offer lists none, and a driver that can't
	/// list sizes fails with `ENOTTY`.
	pub fn frame_sizes(&self, fourcc: FourCC) -> impl FusedIterator<Item = io::Result<FrameSizeEnum>> + '_ {
		framesize::list(fourcc, |desc| {
			// SAFETY: the fd is open while `self` lives, and ENUM_FRAMESIZES
			// reads and writes one `v4l2_frmsizeenum`.
			unsafe {
				v4l2::ioctl(
					self.handle.fd(),
					v4l2::vidioc::VIDIOC_ENUM_FRAMESIZES,
					(&raw mut *desc).cast(),
				)
			}
		})
	}

	/// Lists the frame intervals the driver supports for `fourcc` at `width` by
	/// `height` pixels (`VIDIOC_ENUM_FRAMEINTERVALS`), read and ended as in
	/// [`formats`](Self::formats).
	///
	/// A format or size the device doesn't offer lists none, and a driver that
	/// can't list intervals fails with `ENOTTY`.
	pub fn frame_intervals(
		&self,
		fourcc: FourCC,
		width: u32,
		height: u32,
	) -> impl FusedIterator<Item = io::Result<FrameIntervalEnum>> + '_ {
		frameinterval::list(fourcc, width, height, |desc| {
			// SAFETY: the fd is open while `self` lives, and ENUM_FRAMEINTERVALS
			// reads and writes one `v4l2_frmivalenum`.
			unsafe {
				v4l2::ioctl(
					self.handle.fd(),
					v4l2::vidioc::VIDIOC_ENUM_FRAMEINTERVALS,
					(&raw mut *desc).cast(),
				)
			}
		})
	}
}

/// The open file descriptor of a device node, shared by its [`Device`] and
/// streams.
///
/// Dropping the last reference closes the node.
pub(crate) struct Handle {
	fd: OwnedFd,
	/// One bit per [`buffer::Type`] whose queue a stream holds, since a second
	/// stream's `VIDIOC_REQBUFS` would silently replace the first's buffers.
	queues: AtomicU32,
}

impl Handle {
	pub(crate) fn new(fd: OwnedFd) -> Self {
		Self {
			fd,
			queues: AtomicU32::new(0),
		}
	}

	/// Claims the `buf_type` queue for one stream until the [`Claim`] drops,
	/// failing with [`io::ErrorKind::ResourceBusy`] while another holds it.
	pub(crate) fn claim(self: &Arc<Self>, buf_type: buffer::Type) -> io::Result<Claim> {
		// Every `Type` discriminant is below 32.
		let bit = 1 << buf_type as u32;
		if self.queues.fetch_or(bit, Ordering::AcqRel) & bit != 0 {
			return Err(io::Error::new(
				io::ErrorKind::ResourceBusy,
				format!("a stream already holds the {buf_type:?} queue"),
			));
		}
		Ok(Claim {
			handle: self.clone(),
			bit,
		})
	}

	/// The raw file descriptor, open while this handle lives.
	pub(crate) fn fd(&self) -> std::os::raw::c_int {
		self.fd.as_raw_fd()
	}

	/// Waits until the file descriptor reports one of `events`, a `libc::POLL*`
	/// mask such as `POLLIN`, or an error or hangup, returning all it reported, or
	/// zero if nothing came by `deadline`; `None` waits forever.
	///
	/// A deadline already past still checks once. Neither an interrupting signal
	/// nor `poll`'s longest wait ends this one early.
	pub(crate) fn poll(&self, events: i16, deadline: Option<Instant>) -> io::Result<i16> {
		wait(deadline, Instant::now, |timeout| {
			#[cfg(any(test, feature = "fuzz"))]
			if let Some(revents) = v4l2::mock::poll(events) {
				return Ok(revents);
			}

			let mut fds = [libc::pollfd {
				fd: self.fd(),
				events,
				revents: 0,
			}];
			// SAFETY: `fds` is one valid `pollfd`, and its length is the count passed.
			match unsafe { libc::poll(fds.as_mut_ptr(), 1, timeout) } {
				-1 => Err(io::Error::last_os_error()),
				_ => Ok(fds[0].revents),
			}
		})
	}
}

/// Calls `poll` with the milliseconds left until `deadline` by the clock `now`,
/// or -1 without one, until it reports events, fails, or the deadline passes,
/// which returns zero.
fn wait(
	deadline: Option<Instant>,
	now: impl Fn() -> Instant,
	mut poll: impl FnMut(i32) -> io::Result<i16>,
) -> io::Result<i16> {
	loop {
		let timeout = deadline.map_or(-1, |deadline| poll_timeout(deadline.saturating_duration_since(now())));
		match poll(timeout) {
			Ok(0) => {}
			Ok(revents) => return Ok(revents),
			Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
			Err(err) => return Err(err),
		}
		if deadline.is_some_and(|deadline| now() >= deadline) {
			return Ok(0);
		}
	}
}

/// Converts what is left of a wait to `poll`'s milliseconds, up to its longest.
/// Rounds up, so the last partial millisecond sleeps rather than spins.
fn poll_timeout(left: Duration) -> i32 {
	i32::try_from(left.as_nanos().div_ceil(1_000_000)).unwrap_or(i32::MAX)
}

/// One stream's hold on a queue of a [`Handle`], released on drop.
pub(crate) struct Claim {
	handle: Arc<Handle>,
	bit: u32,
}

impl Claim {
	pub(crate) fn handle(&self) -> &Handle {
		&self.handle
	}
}

impl Drop for Claim {
	fn drop(&mut self) {
		self.handle.queues.fetch_and(!self.bit, Ordering::AcqRel);
	}
}

#[cfg(test)]
mod test;
