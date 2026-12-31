use libc::{_IOR, _IOW, _IOWR};

use crate::sys::*;

/// An ioctl request code, the type [`libc::ioctl`] takes (`c_ulong`, or
/// `c_int` on musl).
#[expect(non_camel_case_types, reason = "mirrors the kernel's `_IOC_TYPE`")]
pub type _IOC_TYPE = libc::Ioctl;

// libc's `_IO*` follow each architecture's `asm/ioctl.h`, whose direction
// bits and size width differ on mips, powerpc, and sparc.
const V: u32 = b'V' as u32;

/// Queries the driver, device name, and capabilities.
pub const VIDIOC_QUERYCAP: _IOC_TYPE = _IOR::<v4l2_capability>(V, 0);
/// Enumerates the formats a queue offers, one index per call.
pub const VIDIOC_ENUM_FMT: _IOC_TYPE = _IOWR::<v4l2_fmtdesc>(V, 2);
/// Gets a queue's current format.
pub const VIDIOC_G_FMT: _IOC_TYPE = _IOWR::<v4l2_format>(V, 4);
/// Sets a queue's format, adjusted to what the driver supports.
pub const VIDIOC_S_FMT: _IOC_TYPE = _IOWR::<v4l2_format>(V, 5);
/// Allocates a queue's buffers, or frees them with a count of zero.
pub const VIDIOC_REQBUFS: _IOC_TYPE = _IOWR::<v4l2_requestbuffers>(V, 8);
/// Queries a buffer's state and mmap offset.
pub const VIDIOC_QUERYBUF: _IOC_TYPE = _IOWR::<v4l2_buffer>(V, 9);
/// Queues a buffer with the driver.
pub const VIDIOC_QBUF: _IOC_TYPE = _IOWR::<v4l2_buffer>(V, 15);
/// Dequeues a buffer the driver has finished.
pub const VIDIOC_DQBUF: _IOC_TYPE = _IOWR::<v4l2_buffer>(V, 17);
/// Starts streaming on a queue.
pub const VIDIOC_STREAMON: _IOC_TYPE = _IOW::<std::os::raw::c_int>(V, 18);
/// Stops streaming on a queue, returning its buffers to userspace.
pub const VIDIOC_STREAMOFF: _IOC_TYPE = _IOW::<std::os::raw::c_int>(V, 19);
/// Gets a queue's streaming parameters, such as the frame interval.
pub const VIDIOC_G_PARM: _IOC_TYPE = _IOWR::<v4l2_streamparm>(V, 21);
/// Sets a queue's streaming parameters.
pub const VIDIOC_S_PARM: _IOC_TYPE = _IOWR::<v4l2_streamparm>(V, 22);
/// Gets a control's value.
pub const VIDIOC_G_CTRL: _IOC_TYPE = _IOWR::<v4l2_control>(V, 27);
/// Sets a control's value.
pub const VIDIOC_S_CTRL: _IOC_TYPE = _IOWR::<v4l2_control>(V, 28);
/// Describes a control.
pub const VIDIOC_QUERYCTRL: _IOC_TYPE = _IOWR::<v4l2_queryctrl>(V, 36);
/// Enumerates the frame sizes a format supports.
pub const VIDIOC_ENUM_FRAMESIZES: _IOC_TYPE = _IOWR::<v4l2_frmsizeenum>(V, 74);
/// Enumerates the frame intervals a format and size support.
pub const VIDIOC_ENUM_FRAMEINTERVALS: _IOC_TYPE = _IOWR::<v4l2_frmivalenum>(V, 75);
/// Sends an encoder a command, such as start or stop.
pub const VIDIOC_ENCODER_CMD: _IOC_TYPE = _IOWR::<v4l2_encoder_cmd>(V, 77);
/// Dequeues a pending event.
pub const VIDIOC_DQEVENT: _IOC_TYPE = _IOR::<v4l2_event>(V, 89);
/// Subscribes to an event.
pub const VIDIOC_SUBSCRIBE_EVENT: _IOC_TYPE = _IOW::<v4l2_event_subscription>(V, 90);
/// Gets a selection rectangle, such as crop or compose.
pub const VIDIOC_G_SELECTION: _IOC_TYPE = _IOWR::<v4l2_selection>(V, 94);
/// Sets a selection rectangle.
pub const VIDIOC_S_SELECTION: _IOC_TYPE = _IOWR::<v4l2_selection>(V, 95);
/// Sends a decoder a command, such as start or stop.
pub const VIDIOC_DECODER_CMD: _IOC_TYPE = _IOWR::<v4l2_decoder_cmd>(V, 96);

#[cfg(test)]
mod tests {
	use super::*;

	/// The values `videodev2.h` expands to under `asm-generic/ioctl.h`. A
	/// wrong code is `ENOTTY` at runtime on whichever board reaches it first,
	/// so the shifts, the direction bits, and the generated struct sizes are
	/// pinned here. The codes are `c_ulong` (`c_int` on musl), so compare as
	/// `u32`.
	#[test]
	#[cfg(not(any(
		target_arch = "mips",
		target_arch = "mips64",
		target_arch = "powerpc",
		target_arch = "powerpc64",
		target_arch = "sparc",
		target_arch = "sparc64",
	)))]
	fn codes_match_the_header() {
		assert_eq!(VIDIOC_QUERYCAP as u32, 0x8068_5600);
		// `v4l2_window` drops pointer padding: a 208-byte format shrinks to 204.
		#[cfg(target_pointer_width = "64")]
		assert_eq!(VIDIOC_S_FMT as u32, 0xc0d0_5605);
		#[cfg(target_pointer_width = "32")]
		assert_eq!(VIDIOC_S_FMT as u32, 0xc0cc_5605);
		assert_eq!(VIDIOC_STREAMON as u32, 0x4004_5612);
		// An event holds a `timespec`, 8 bytes with a 32-bit `time_t` and 16 with a
		// 64-bit one, which 32-bit musl has had since 1.2. The ABI's `u64` alignment,
		// 4 on 32-bit x86 and 8 elsewhere, pads it by up to 8 more.
		let dqevent = match (size_of::<libc::timespec>(), align_of::<u64>()) {
			(16, 8) => 0x8088_5659,
			(16, 4) | (8, 8) => 0x8080_5659,
			(8, 4) => 0x8078_5659,
			layout => panic!("no known event has the timespec size and u64 alignment {layout:?}"),
		};
		assert_eq!(VIDIOC_DQEVENT as u32, dqevent);
		assert_eq!(VIDIOC_SUBSCRIBE_EVENT as u32, 0x4020_565a);
		assert_eq!(VIDIOC_G_SELECTION as u32, 0xc040_565e);
		assert_eq!(VIDIOC_DECODER_CMD as u32, 0xc048_5660);
	}

	/// These architectures' `asm/ioctl.h` uses three direction bits (read 2,
	/// write 4) over a 13-bit size.
	#[test]
	#[cfg(any(
		target_arch = "mips",
		target_arch = "mips64",
		target_arch = "powerpc",
		target_arch = "powerpc64",
		target_arch = "sparc",
		target_arch = "sparc64",
	))]
	fn codes_match_the_header() {
		assert_eq!(VIDIOC_QUERYCAP as u32, 0x4068_5600);
		assert_eq!(VIDIOC_STREAMON as u32, 0x8004_5612);
		assert_eq!(VIDIOC_G_SELECTION as u32, 0xc040_565e);
	}
}
