use bitflags::bitflags;
use std::fmt;

use crate::sys::{
	v4l2_buf_type_V4L2_BUF_TYPE_VIDEO_CAPTURE, v4l2_buf_type_V4L2_BUF_TYPE_VIDEO_CAPTURE_MPLANE,
	v4l2_buf_type_V4L2_BUF_TYPE_VIDEO_OUTPUT_MPLANE, v4l2_buffer,
};
use crate::timestamp::Timestamp;

/// A queue's buffer type (`v4l2_buf_type`), which picks the queue a stream or
/// ioctl acts on. A device node may have several queues.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Type {
	/// Single-planar video capture, such as a camera.
	Capture = v4l2_buf_type_V4L2_BUF_TYPE_VIDEO_CAPTURE,
	/// What a codec hands back, whose buffers have one or more planes.
	CaptureMplane = v4l2_buf_type_V4L2_BUF_TYPE_VIDEO_CAPTURE_MPLANE,
	/// What a codec is fed, whose buffers have one or more planes.
	OutputMplane = v4l2_buf_type_V4L2_BUF_TYPE_VIDEO_OUTPUT_MPLANE,
}

impl Type {
	/// Whether a `v4l2_buffer` of this type points at an array of planes.
	pub(crate) fn is_multiplanar(self) -> bool {
		matches!(self, Type::CaptureMplane | Type::OutputMplane)
	}
}

bitflags! {
	/// A buffer's state and contents (`V4L2_BUF_FLAG_*`), as the driver reports
	/// them; unknown bits from a newer kernel are kept.
	#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
	pub struct Flags: u32 {
		/// Buffer is mapped
		const MAPPED                = 0x00000001;
		/// Buffer is queued for processing
		const QUEUED                = 0x00000002;
		/// Buffer is ready
		const DONE                  = 0x00000004;
		/// Image is a keyframe (I-frame)
		const KEYFRAME              = 0x00000008;
		/// Image is a P-frame
		const PFRAME                = 0x00000010;
		/// Image is a B-frame
		const BFRAME                = 0x00000020;
		/// Buffer is ready, but the data contained within is corrupted
		const ERROR                 = 0x00000040;
		/// Buffer is added to an unqueued request
		const IN_REQUEST            = 0x00000080;
		/// Timecode field is valid
		const TIMECODE              = 0x00000100;
		/// Don't return the capture buffer until OUTPUT timestamp changes
		const M2M_HOLD_CAPTURE_BUF  = 0x00000200;
		/// Buffer is prepared for queuing
		const PREPARED              = 0x00000400;
		/// Skip invalidating the CPU cache when the buffer is dequeued
		const NO_CACHE_INVALIDATE   = 0x00000800;
		/// Skip cleaning the CPU cache when the buffer is queued
		const NO_CACHE_CLEAN        = 0x00001000;
		/// Mask of the timestamp type bits
		const TIMESTAMP_MASK        = 0x0000e000;
		/// The timestamp's clock is unknown (the type bits are zero)
		const TIMESTAMP_UNKNOWN     = 0x00000000;
		/// The timestamp is from `CLOCK_MONOTONIC`
		const TIMESTAMP_MONOTONIC   = 0x00002000;
		/// The timestamp is copied from the matching output buffer
		const TIMESTAMP_COPY        = 0x00004000;
		/// Mask of the timestamp source bits
		const TSTAMP_SRC_MASK       = 0x00070000;
		/// The timestamp is taken at the end of the frame (the source bits are zero)
		const TSTAMP_SRC_EOF        = 0x00000000;
		/// The timestamp is taken at the start of exposure
		const TSTAMP_SRC_SOE        = 0x00010000;
		/// The last buffer a memory-to-memory encoder or decoder produces before stopping
		const LAST                  = 0x00100000;
		/// request_fd is valid
		const REQUEST_FD            = 0x00800000;
	}
}

impl From<u32> for Flags {
	fn from(flags: u32) -> Self {
		Self::from_bits_retain(flags)
	}
}

impl From<Flags> for u32 {
	fn from(flags: Flags) -> Self {
		flags.bits()
	}
}

impl fmt::Display for Flags {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Debug::fmt(self, f)
	}
}

/// What the driver reported about a dequeued buffer.
#[derive(Debug, Copy, Clone, Default)]
pub struct Metadata {
	/// Buffer flags
	pub flags: Flags,
	/// Field order of the image (`v4l2_field`), such as `V4L2_FIELD_NONE` for
	/// progressive frames
	pub field: u32,
	/// When the frame was captured, with [`Flags::TIMESTAMP_MASK`] saying against
	/// which clock, or the timestamp its input buffer was queued with
	pub timestamp: Timestamp,
	/// Frame counter, which skips the numbers of frames the driver dropped
	pub sequence: u32,
}

impl From<&v4l2_buffer> for Metadata {
	fn from(buffer: &v4l2_buffer) -> Self {
		Self {
			flags: buffer.flags.into(),
			field: buffer.field,
			timestamp: Timestamp {
				sec: buffer.timestamp.tv_sec,
				usec: buffer.timestamp.tv_usec as libc::time_t,
			},
			sequence: buffer.sequence,
		}
	}
}
