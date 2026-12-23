#![warn(missing_docs)]
// The crate is empty off Linux, so its docs, whose links and example need the
// API, apply only there.
#![cfg_attr(not(target_os = "linux"), doc = "Video4Linux 2 bindings, available only on Linux.")]
#![cfg_attr(
	target_os = "linux",
	doc = r#"Safe bindings for the kernel's Video4Linux 2 (v4l2) API, forked from the
`v4l` crate with the `videodev2.h` bindings checked in, so a build needs
neither libclang nor the kernel headers. Device operations use Linux V4L2
directly.

# Overview

Open a device with [`Device::with_path`] or use [`Device::new`] with the index in
its path, such as `0` for `/dev/video0`.

Capture a frame from `/dev/video0` using memory-mapped buffers.

```no_run
use std::num::NonZeroU32;
use std::time::Duration;

use kodecs_v4l::io::mmap::Stream;
use kodecs_v4l::Device;

let dev = Device::new(0)?;
let mut stream = Stream::new(&dev, NonZeroU32::new(4).unwrap(), Some(Duration::from_secs(1)))?;
let (frame, meta) = stream.next_frame()?;
println!("Frame size: {}, seq: {}, timestamp: {}", frame.len(), meta.sequence, meta.timestamp);
# Ok::<(), std::io::Error>(())
```

# Ownership

A [`Device`] and every stream opened on it share one
[`Handle`](device::Handle), so the device node stays open until the last of
them drops, and a stream may outlive its `Device`. A
[`Stream`](io::mmap::Stream) owns its memory-mapped buffers and lends each
captured frame until the next [`next_frame`](io::mmap::Stream::next_frame)
call; see each for the details.

# Hardware codecs

[`m2m`] drives a memory-to-memory encoder or decoder. No hardware codec has been
verified yet, only the kernel's virtual one.

# Raw access

For ioctls the safe API lacks, [`sys`] holds the
kernel's structs and [`v4l2`] the unsafe calls and request codes. Pass them
[`Handle::fd`](device::Handle::fd); each call's `# Safety` section states what
the caller must uphold.
"#
)]
#![cfg(target_os = "linux")]

pub mod sys;

/// Raw V4L2 calls and ioctl request codes, for what the safe API leaves out.
pub mod v4l2;

/// The flags and metadata of a dequeued buffer.
pub mod buffer;
/// What a device node can do, from `VIDIOC_QUERYCAP`.
pub mod capability;
/// Discovery of the video device nodes on this system.
pub mod context;
/// Driver settings, such as a codec's bitrate.
pub mod control;
/// Opening a device node, listing what it supports, and the file descriptor it shares with its streams.
pub mod device;
mod enumerate;
/// Pixel formats: the negotiated format, its four-character code, and format descriptions.
pub mod format;
/// Rational numbers for frame intervals.
pub mod fraction;
/// Frame intervals a driver supports, from [`Device::frame_intervals`].
pub mod frameinterval;
/// Frame sizes a driver supports, from [`Device::frame_sizes`].
pub mod framesize;
pub mod m2m;
/// Capture parameters such as the frame interval.
pub mod parameters;
/// Buffer timestamps.
pub mod timestamp;

/// Streaming I/O, which moves frames through buffers the driver fills.
pub mod io;

pub use {
	capability::Capabilities,
	device::Device,
	format::{Format, FourCC},
	fraction::Fraction,
	timestamp::Timestamp,
};

/// A driver's NUL-terminated string field, which may fill the whole array and
/// isn't guaranteed to be UTF-8.
fn c_string(bytes: &[u8]) -> String {
	let len = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
	String::from_utf8_lossy(&bytes[..len]).into_owned()
}

#[cfg(test)]
mod test;
