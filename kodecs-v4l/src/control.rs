use std::marker::PhantomData;

use crate::sys::*;

/// A driver setting that takes values of type `T`, read and set with
/// [`Device::control`](crate::Device::control) and
/// [`Device::set_control`](crate::Device::set_control).
///
/// No driver has every control here; [`Device::has_control`](crate::Device::has_control)
/// says whether one does.
#[derive(Debug)]
pub struct Control<T> {
	pub(crate) id: u32,
	value: PhantomData<fn(T) -> T>,
}

impl<T> Control<T> {
	const fn new(id: u32) -> Self {
		Self { id, value: PhantomData }
	}
}

impl<T> Clone for Control<T> {
	fn clone(&self) -> Self {
		*self
	}
}

impl<T> Copy for Control<T> {}

/// A type a [`Control`] takes.
pub trait Value: sealed::Raw {}

impl<T: sealed::Raw> Value for T {}

pub(crate) mod sealed {
	/// How a value crosses the ioctl, as the kernel's 32-bit integer.
	#[expect(unnameable_types, reason = "only this crate's types implement it")]
	pub trait Raw: Sized {
		fn into_raw(self) -> i32;

		/// `None` for a value the type can't name, such as a menu entry from a
		/// newer kernel.
		fn from_raw(raw: i32) -> Option<Self>;
	}
}

use sealed::Raw;

impl Raw for i32 {
	fn into_raw(self) -> i32 {
		self
	}

	fn from_raw(raw: i32) -> Option<Self> {
		Some(raw)
	}
}

impl Raw for bool {
	fn into_raw(self) -> i32 {
		self.into()
	}

	fn from_raw(raw: i32) -> Option<Self> {
		Some(raw != 0)
	}
}

/// A button, which acts when set and holds no value.
impl Raw for () {
	fn into_raw(self) -> i32 {
		0
	}

	fn from_raw(_: i32) -> Option<Self> {
		Some(())
	}
}

/// The coded bitrate in bits per second, which a driver may let change while it encodes.
pub const BITRATE: Control<i32> = Control::new(V4L2_CID_MPEG_VIDEO_BITRATE);
/// How closely an encoder holds to [`BITRATE`].
pub const BITRATE_MODE: Control<BitrateMode> = Control::new(V4L2_CID_MPEG_VIDEO_BITRATE_MODE);
/// Frames from one keyframe to the next.
pub const GOP_SIZE: Control<i32> = Control::new(V4L2_CID_MPEG_VIDEO_GOP_SIZE);
/// Codes the next frame queued as a keyframe.
pub const FORCE_KEY_FRAME: Control<()> = Control::new(V4L2_CID_MPEG_VIDEO_FORCE_KEY_FRAME);
/// Whether an encoder may skip frames to hold the bitrate.
pub const FRAME_SKIP_MODE: Control<FrameSkipMode> = Control::new(V4L2_CID_MPEG_VIDEO_FRAME_SKIP_MODE);
/// [`FRAME_SKIP_MODE`] as Samsung's `s5p-mfc` named it before there was a common control.
pub const MFC51_FRAME_SKIP_MODE: Control<FrameSkipMode> = Control::new(V4L2_CID_MPEG_MFC51_VIDEO_FRAME_SKIP_MODE);
/// Where an encoder puts the stream's parameter sets.
pub const HEADER_MODE: Control<HeaderMode> = Control::new(V4L2_CID_MPEG_VIDEO_HEADER_MODE);
/// Repeats the sequence headers (H.264's SPS and PPS) through the stream. Most
/// encoders have this or [`PREPEND_SPS_PPS_TO_IDR`], not both.
pub const REPEAT_SEQUENCE_HEADER: Control<bool> = Control::new(V4L2_CID_MPEG_VIDEO_REPEAT_SEQ_HEADER);
/// Puts the SPS and PPS ahead of every IDR frame.
pub const PREPEND_SPS_PPS_TO_IDR: Control<bool> = Control::new(V4L2_CID_MPEG_VIDEO_PREPEND_SPSPPS_TO_IDR);
/// The H.264 profile an encoder writes.
pub const H264_PROFILE: Control<H264Profile> = Control::new(V4L2_CID_MPEG_VIDEO_H264_PROFILE);
/// The H.264 level an encoder writes, whose limits some drivers hold the frame size to.
pub const H264_LEVEL: Control<H264Level> = Control::new(V4L2_CID_MPEG_VIDEO_H264_LEVEL);
/// The lowest quantizer an H.264 encoder uses, from 0 to 51.
pub const H264_MIN_QP: Control<i32> = Control::new(V4L2_CID_MPEG_VIDEO_H264_MIN_QP);
/// The highest quantizer an H.264 encoder uses, from 0 to 51.
pub const H264_MAX_QP: Control<i32> = Control::new(V4L2_CID_MPEG_VIDEO_H264_MAX_QP);
/// The capture buffers a driver needs before it can decode the current stream (read-only).
pub const MIN_BUFFERS_FOR_CAPTURE: Control<i32> = Control::new(V4L2_CID_MIN_BUFFERS_FOR_CAPTURE);

/// Declares a menu control's values with the kernel's numbers.
macro_rules! menu {
	($(#[$doc:meta])* $name:ident { $($(#[$entry_doc:meta])* $entry:ident = $raw:expr,)* }) => {
		$(#[$doc])*
		#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
		#[repr(u32)]
		#[non_exhaustive]
		pub enum $name { $($(#[$entry_doc])* $entry = $raw,)* }

		impl Raw for $name {
			fn into_raw(self) -> i32 {
				self as i32
			}

			fn from_raw(raw: i32) -> Option<Self> {
				[$(Self::$entry),*].into_iter().find(|entry| *entry as i32 == raw)
			}
		}
	};
}

menu! {
	/// How an encoder spends its bitrate, for [`BITRATE_MODE`].
	BitrateMode {
		/// Variable
		Vbr = v4l2_mpeg_video_bitrate_mode_V4L2_MPEG_VIDEO_BITRATE_MODE_VBR,
		/// Constant
		Cbr = v4l2_mpeg_video_bitrate_mode_V4L2_MPEG_VIDEO_BITRATE_MODE_CBR,
		/// Constant quality, whatever that costs
		Cq = v4l2_mpeg_video_bitrate_mode_V4L2_MPEG_VIDEO_BITRATE_MODE_CQ,
	}
}

menu! {
	/// When an encoder skips frames, for [`FRAME_SKIP_MODE`].
	FrameSkipMode {
		/// Never
		Disabled = v4l2_mpeg_video_frame_skip_mode_V4L2_MPEG_VIDEO_FRAME_SKIP_MODE_DISABLED,
		/// To stay within the level's limits
		LevelLimit = v4l2_mpeg_video_frame_skip_mode_V4L2_MPEG_VIDEO_FRAME_SKIP_MODE_LEVEL_LIMIT,
		/// To stay within the rate controller's buffer
		BufferLimit = v4l2_mpeg_video_frame_skip_mode_V4L2_MPEG_VIDEO_FRAME_SKIP_MODE_BUF_LIMIT,
	}
}

menu! {
	/// Which buffer the parameter sets come in, for [`HEADER_MODE`].
	HeaderMode {
		/// One of their own, which answers no frame
		Separate = v4l2_mpeg_video_header_mode_V4L2_MPEG_VIDEO_HEADER_MODE_SEPARATE,
		/// The first frame's
		JoinedWithFirstFrame = v4l2_mpeg_video_header_mode_V4L2_MPEG_VIDEO_HEADER_MODE_JOINED_WITH_1ST_FRAME,
	}
}

menu! {
	/// An H.264 profile, for [`H264_PROFILE`].
	H264Profile {
		/// Baseline
		Baseline = v4l2_mpeg_video_h264_profile_V4L2_MPEG_VIDEO_H264_PROFILE_BASELINE,
		/// Constrained Baseline
		ConstrainedBaseline = v4l2_mpeg_video_h264_profile_V4L2_MPEG_VIDEO_H264_PROFILE_CONSTRAINED_BASELINE,
		/// Main
		Main = v4l2_mpeg_video_h264_profile_V4L2_MPEG_VIDEO_H264_PROFILE_MAIN,
		/// High
		High = v4l2_mpeg_video_h264_profile_V4L2_MPEG_VIDEO_H264_PROFILE_HIGH,
		/// Constrained High
		ConstrainedHigh = v4l2_mpeg_video_h264_profile_V4L2_MPEG_VIDEO_H264_PROFILE_CONSTRAINED_HIGH,
	}
}

menu! {
	/// An H.264 level, for [`H264_LEVEL`].
	H264Level {
		/// Level 1
		L1_0 = v4l2_mpeg_video_h264_level_V4L2_MPEG_VIDEO_H264_LEVEL_1_0,
		/// Level 1b
		L1B = v4l2_mpeg_video_h264_level_V4L2_MPEG_VIDEO_H264_LEVEL_1B,
		/// Level 1.1
		L1_1 = v4l2_mpeg_video_h264_level_V4L2_MPEG_VIDEO_H264_LEVEL_1_1,
		/// Level 1.2
		L1_2 = v4l2_mpeg_video_h264_level_V4L2_MPEG_VIDEO_H264_LEVEL_1_2,
		/// Level 1.3
		L1_3 = v4l2_mpeg_video_h264_level_V4L2_MPEG_VIDEO_H264_LEVEL_1_3,
		/// Level 2
		L2_0 = v4l2_mpeg_video_h264_level_V4L2_MPEG_VIDEO_H264_LEVEL_2_0,
		/// Level 2.1
		L2_1 = v4l2_mpeg_video_h264_level_V4L2_MPEG_VIDEO_H264_LEVEL_2_1,
		/// Level 2.2
		L2_2 = v4l2_mpeg_video_h264_level_V4L2_MPEG_VIDEO_H264_LEVEL_2_2,
		/// Level 3
		L3_0 = v4l2_mpeg_video_h264_level_V4L2_MPEG_VIDEO_H264_LEVEL_3_0,
		/// Level 3.1
		L3_1 = v4l2_mpeg_video_h264_level_V4L2_MPEG_VIDEO_H264_LEVEL_3_1,
		/// Level 3.2
		L3_2 = v4l2_mpeg_video_h264_level_V4L2_MPEG_VIDEO_H264_LEVEL_3_2,
		/// Level 4
		L4_0 = v4l2_mpeg_video_h264_level_V4L2_MPEG_VIDEO_H264_LEVEL_4_0,
		/// Level 4.1
		L4_1 = v4l2_mpeg_video_h264_level_V4L2_MPEG_VIDEO_H264_LEVEL_4_1,
		/// Level 4.2
		L4_2 = v4l2_mpeg_video_h264_level_V4L2_MPEG_VIDEO_H264_LEVEL_4_2,
		/// Level 5
		L5_0 = v4l2_mpeg_video_h264_level_V4L2_MPEG_VIDEO_H264_LEVEL_5_0,
		/// Level 5.1
		L5_1 = v4l2_mpeg_video_h264_level_V4L2_MPEG_VIDEO_H264_LEVEL_5_1,
		/// Level 5.2
		L5_2 = v4l2_mpeg_video_h264_level_V4L2_MPEG_VIDEO_H264_LEVEL_5_2,
		/// Level 6
		L6_0 = v4l2_mpeg_video_h264_level_V4L2_MPEG_VIDEO_H264_LEVEL_6_0,
		/// Level 6.1
		L6_1 = v4l2_mpeg_video_h264_level_V4L2_MPEG_VIDEO_H264_LEVEL_6_1,
		/// Level 6.2
		L6_2 = v4l2_mpeg_video_h264_level_V4L2_MPEG_VIDEO_H264_LEVEL_6_2,
	}
}
