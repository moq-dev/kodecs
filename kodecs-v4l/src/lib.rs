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
use kodecs_v4l::buffer::Type;
use kodecs_v4l::io::mmap::Stream;
use kodecs_v4l::Device;

let dev = Device::new(0)?;
let mut stream = Stream::with_buffers(&dev, Type::VideoCapture, 4)?
    .start()
    .map_err(|(err, _)| err)?;
let (buf, meta) = stream.next_frame()?;
let frame = buf.get(..meta.bytesused as usize).ok_or(std::io::ErrorKind::InvalidData)?;
println!("Frame size: {}, seq: {}, timestamp: {}", frame.len(), meta.sequence, meta.timestamp);
# Ok::<(), std::io::Error>(())
```
"#
)]
#![cfg(target_os = "linux")]

pub mod sys;

pub mod v4l2;

pub mod buffer;
pub mod capability;
pub mod context;
pub mod device;
pub mod format;
pub mod fraction;
pub mod frameinterval;
pub mod framesize;
pub mod memory;
pub mod parameters;
pub mod timestamp;
pub mod video;

pub mod io;

pub use {
	capability::Capabilities,
	device::Device,
	format::{Format, FourCC},
	fraction::Fraction,
	memory::Memory,
	timestamp::Timestamp,
};

/// A driver's NUL-terminated string field, which may fill the whole array and
/// isn't guaranteed to be UTF-8.
fn c_string(bytes: &[u8]) -> String {
	let len = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
	String::from_utf8_lossy(&bytes[..len]).into_owned()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn driver_strings_never_panic() {
		assert_eq!(c_string(b"vivid\0\0\0"), "vivid");
		assert_eq!(c_string(b"full"), "full");
		assert_eq!(c_string(b"stale\0junk"), "stale");
		assert_eq!(c_string(b"bad\xff\0"), "bad\u{fffd}");
	}

	#[test]
	fn kernel_flags_survive_conversion() {
		// A newer kernel can return any bit, alone or alongside known flags.
		for raw in (0..32).flat_map(|bit| [1u32 << bit, !(1u32 << bit)]) {
			assert_eq!(u32::from(buffer::Flags::from(raw)), raw);
			assert_eq!(u32::from(capability::Flags::from(raw)), raw);
			assert_eq!(u32::from(format::description::Flags::from(raw)), raw);
			assert_eq!(u32::from(parameters::Capabilities::from(raw)), raw);
			assert_eq!(u32::from(video::capture::parameters::Modes::from(raw)), raw);
		}
	}
}
