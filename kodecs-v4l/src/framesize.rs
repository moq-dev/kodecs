use std::iter::FusedIterator;
use std::{fmt, io, mem};

use crate::enumerate::entries;
use crate::format::FourCC;
use crate::sys::*;

/// A frame size a driver supports for one format, from
/// [`Device::frame_sizes`](crate::Device::frame_sizes).
#[derive(Debug)]
pub enum FrameSizeEnum {
	/// One supported size; a driver lists each in turn
	Discrete(Discrete),
	/// A range of sizes; a continuous range accepts any size between its limits
	Stepwise(Stepwise),
}

/// Lists through `ioctl`, which issues `VIDIOC_ENUM_FRAMESIZES` on its argument.
pub(crate) fn list(
	fourcc: FourCC,
	mut ioctl: impl FnMut(&mut v4l2_frmsizeenum) -> io::Result<()>,
) -> impl FusedIterator<Item = io::Result<FrameSizeEnum>> {
	entries(move |index| {
		let mut desc = v4l2_frmsizeenum {
			index,
			pixel_format: fourcc.into(),
			// SAFETY: `v4l2_frmsizeenum` is integers and unions of them, valid as zeros.
			..unsafe { mem::zeroed() }
		};
		ioctl(&mut desc)?;
		FrameSizeEnum::from_raw(desc)
	})
}

impl fmt::Display for FrameSizeEnum {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			FrameSizeEnum::Discrete(val) => write!(f, "Discrete({val})"),
			FrameSizeEnum::Stepwise(val) => write!(f, "Stepwise({val})"),
		}
	}
}

impl FrameSizeEnum {
	/// Fails on a type this crate doesn't know.
	fn from_raw(desc: v4l2_frmsizeenum) -> io::Result<Self> {
		// SAFETY: `type_` names the union member the driver filled, and every
		// member is plain integers, valid for any bits.
		unsafe {
			#[expect(non_upper_case_globals, reason = "the arms match bindgen's C constant names")]
			match desc.type_ {
				v4l2_frmsizetypes_V4L2_FRMSIZE_TYPE_DISCRETE => Ok({
					FrameSizeEnum::Discrete(Discrete {
						width: desc.__bindgen_anon_1.discrete.width,
						height: desc.__bindgen_anon_1.discrete.height,
					})
				}),
				v4l2_frmsizetypes_V4L2_FRMSIZE_TYPE_STEPWISE | v4l2_frmsizetypes_V4L2_FRMSIZE_TYPE_CONTINUOUS => Ok({
					FrameSizeEnum::Stepwise(Stepwise {
						min_width: desc.__bindgen_anon_1.stepwise.min_width,
						max_width: desc.__bindgen_anon_1.stepwise.max_width,
						step_width: desc.__bindgen_anon_1.stepwise.step_width,
						min_height: desc.__bindgen_anon_1.stepwise.min_height,
						max_height: desc.__bindgen_anon_1.stepwise.max_height,
						step_height: desc.__bindgen_anon_1.stepwise.step_height,
					})
				}),
				typ => Err(io::Error::new(
					io::ErrorKind::InvalidData,
					format!("unknown frame size type: {typ}"),
				)),
			}
		}
	}
}

/// One frame size.
#[derive(Debug)]
pub struct Discrete {
	/// Width of the frame (in pixels).
	pub width: u32,
	/// Height of the frame (in pixels).
	pub height: u32,
}

impl fmt::Display for Discrete {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}x{}", self.width, self.height)
	}
}

/// A range of frame sizes, each dimension from its minimum to its maximum in
/// its step increments.
#[derive(Debug)]
pub struct Stepwise {
	/// Minimum frame width (in pixels).
	pub min_width: u32,
	/// Maximum frame width (in pixels).
	pub max_width: u32,
	/// Frame width step size (in pixels).
	pub step_width: u32,
	/// Minimum frame height (in pixels).
	pub min_height: u32,
	/// Maximum frame height (in pixels).
	pub max_height: u32,
	/// Frame height step size (in pixels).
	pub step_height: u32,
}

impl fmt::Display for Stepwise {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(
			f,
			"{}x{} - {}x{} with step {}/{}",
			self.min_width, self.min_height, self.max_width, self.max_height, self.step_width, self.step_height,
		)
	}
}
