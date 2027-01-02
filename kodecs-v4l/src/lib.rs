#![warn(missing_docs)]
// Keeps the private kernel structs out of the public API.
#![warn(unnameable_types)]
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

A [`Device`] and every stream and codec opened on it share one file
descriptor, so the device node stays open until the last of them drops, and a
stream may outlive its `Device`. A [`Stream`](io::mmap::Stream) owns its
memory-mapped buffers and lends each captured frame until the next
[`next_frame`](io::mmap::Stream::next_frame) call; see each for the details.

# Hardware codecs

[`m2m`] drives a memory-to-memory encoder or decoder. No hardware codec has been
verified yet, only the kernel's virtual one.
"#
)]
#![cfg(target_os = "linux")]

// The portable policy and layout core is generated from the proven Rattle MIR.
// Its modules stay private so the published API remains the existing V4L2 API.
include!(concat!(env!("OUT_DIR"), "/modules.rs"));

type LayoutComponent = [usize; 3];
type FrameLayout = (LayoutComponent, LayoutComponent, LayoutComponent, bool);

mod rattle {
	use crate::api;
	pub(crate) use crate::api::SlotOperation;
	use std::io;

	fn error(error: api::Error) -> io::Error {
		let kind = match error {
			api::Error::InvalidInput => io::ErrorKind::InvalidInput,
			api::Error::InvalidData => io::ErrorKind::InvalidData,
			api::Error::Unsupported => io::ErrorKind::Unsupported,
		};
		io::Error::new(kind, "invalid V4L2 value from portable core")
	}

	pub(crate) fn layout(
		fourcc: u32,
		width: u32,
		height: u32,
		planes: u32,
		strides: [u32; 3],
		sizes: [u32; 3],
		visible: [u32; 4],
	) -> io::Result<super::FrameLayout> {
		let layout = api::layout(
			fourcc.into(),
			width.into(),
			height.into(),
			planes.into(),
			strides[0].into(),
			strides[1].into(),
			strides[2].into(),
			sizes[0].into(),
			sizes[1].into(),
			sizes[2].into(),
			visible[0].into(),
			visible[1].into(),
			visible[2].into(),
			visible[3].into(),
		)
		.map_err(|error| {
			let kind = match error {
				api::Error::InvalidInput => io::ErrorKind::InvalidInput,
				api::Error::InvalidData => io::ErrorKind::InvalidData,
				api::Error::Unsupported => io::ErrorKind::Unsupported,
			};
			io::Error::new(
				kind,
				format!(
						"invalid V4L2 layout for {fourcc:#010x}, {width}x{height}, {planes} planes, strides {strides:?}, sizes {sizes:?}, visible {visible:?}"
				),
			)
		})?;
		let convert = |component: api::Component| {
			Ok::<_, io::Error>([
				usize::try_from(component.plane).map_err(|_| error(api::Error::InvalidData))?,
				usize::try_from(component.offset).map_err(|_| error(api::Error::InvalidData))?,
				usize::try_from(component.stride).map_err(|_| error(api::Error::InvalidData))?,
			])
		};
		let y = convert(layout.y)?;
		let u = convert(layout.u)?;
		let v = layout.v.map(convert).transpose()?;
		let has_v = v.is_some();
		Ok((y, u, v.unwrap_or([0; 3]), has_v))
	}

	pub(crate) fn valid_payload(used: u32, length: u32) -> bool {
		api::valid_payload(used, length)
	}

	pub(crate) fn valid_used(planes: u32, used: [u32; 8], lengths: [u32; 8]) -> bool {
		api::valid_used(
			planes, used[0], used[1], used[2], used[3], used[4], used[5], used[6], used[7], lengths[0], lengths[1],
			lengths[2], lengths[3], lengths[4], lengths[5], lengths[6], lengths[7],
		)
	}

	pub(crate) fn device_capabilities(capabilities: u32, device: u32) -> u32 {
		api::device_capabilities(capabilities, device)
	}

	pub(crate) fn frame_size_kind(kind: u32) -> Option<bool> {
		api::frame_size_kind(kind)
	}

	pub(crate) fn frame_interval_kind(kind: u32) -> Option<bool> {
		api::frame_interval_kind(kind.into())
	}

	pub(crate) fn fourcc_bytes(code: u32) -> [u8; 4] {
		api::fourcc_bytes(code.into()).map(|value| value as u8)
	}

	pub(crate) fn fourcc_code(bytes: [u8; 4]) -> u32 {
		api::fourcc_code(bytes[0].into(), bytes[1].into(), bytes[2].into(), bytes[3].into()) as u32
	}

	pub(crate) fn version_parts(version: u32) -> (u8, u8, u8) {
		let parts = api::version_parts(version.into());
		(parts[0] as u8, parts[1] as u8, parts[2] as u8)
	}

	pub(crate) fn buffer_type_is_multiplanar(kind: u32) -> bool {
		api::buffer_type_is_multiplanar(kind.into())
	}

	pub(crate) fn plane_count(count: u32) -> Option<usize> {
		api::plane_count(count.into()).and_then(|count| usize::try_from(count).ok())
	}

	pub(crate) fn rect_origin(value: i32) -> Option<u32> {
		api::rect_origin(value.into()).map(|value| value as u32)
	}

	pub(crate) fn queue_buffer_type(queue: u32) -> u32 {
		api::queue_buffer_type(queue.into()) as u32
	}

	pub(crate) fn selection_buffer_type(queue: u32) -> u32 {
		api::selection_buffer_type(queue.into()) as u32
	}

	pub(crate) fn ready_to_poll(interest: u8) -> i16 {
		api::ready_to_poll(interest.into()) as i16
	}

	pub(crate) fn queue_slot_transition(
		index: usize,
		count: usize,
		held: bool,
		operation: SlotOperation,
	) -> Option<bool> {
		let result = api::queue_slot_transition(index as u64, count as u64, u64::from(held), operation);
		result.map(|value| value != 0)
	}

	pub(crate) fn dequeue_kind(empty: bool, last: bool) -> u8 {
		api::dequeue_kind(u64::from(empty), u64::from(last)) as u8
	}

	pub(crate) fn poll_decision(revents: i16, interest: u8) -> u8 {
		api::poll_decision(u64::from(revents as u16), interest.into()) as u8
	}

	pub(crate) fn payload_range(offset: u32, used: u32) -> (u32, u32) {
		let range = api::payload_range(offset.into(), used.into());
		(range.0 as u32, range.1 as u32)
	}
}

mod sys;
mod v4l2;

/// The flags and metadata of a dequeued buffer.
pub mod buffer;
/// What a device node can do, from `VIDIOC_QUERYCAP`.
pub mod capability;
/// Discovery of the video device nodes on this system.
pub mod context;
/// Driver settings, such as a codec's bitrate.
pub mod control;
/// Opening a device node, and what it supports.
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
#[cfg(any(test, feature = "fuzz"))]
#[doc(hidden)]
pub mod fuzz;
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
	format::{Colorimetry, Format, FourCC},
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

#[cfg(test)]
mod rattle_core;
