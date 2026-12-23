use std::iter::FusedIterator;
use std::{fmt, io, mem};

use crate::enumerate::entries;
use crate::format::FourCC;
use crate::fraction::Fraction;
use crate::sys::*;

/// A frame interval a driver supports for one format and size, from
/// [`Device::frame_intervals`](crate::Device::frame_intervals).
#[derive(Debug)]
pub enum FrameIntervalEnum {
	/// One supported interval; a driver lists each in turn
	Discrete(Fraction),
	/// A range of intervals; a continuous range accepts any interval from
	/// `min` to `max`, and its `step` means nothing
	Stepwise(Stepwise),
}

/// Lists through `ioctl`, which issues `VIDIOC_ENUM_FRAMEINTERVALS` on its argument.
pub(crate) fn list(
	fourcc: FourCC,
	width: u32,
	height: u32,
	mut ioctl: impl FnMut(&mut v4l2_frmivalenum) -> io::Result<()>,
) -> impl FusedIterator<Item = io::Result<FrameIntervalEnum>> {
	entries(move |index| {
		let mut desc = v4l2_frmivalenum {
			index,
			pixel_format: fourcc.into(),
			width,
			height,
			// SAFETY: `v4l2_frmivalenum` is integers and unions of them, valid as zeros.
			..unsafe { mem::zeroed() }
		};
		ioctl(&mut desc)?;
		FrameIntervalEnum::from_raw(desc)
	})
}

impl fmt::Display for FrameIntervalEnum {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			FrameIntervalEnum::Discrete(val) => write!(f, "Discrete({val})"),
			FrameIntervalEnum::Stepwise(val) => write!(f, "Stepwise({val})"),
		}
	}
}

impl FrameIntervalEnum {
	/// Fails on a type this crate doesn't know.
	fn from_raw(desc: v4l2_frmivalenum) -> io::Result<Self> {
		// SAFETY: `type_` names the union member the driver filled, and every
		// member is plain integers, valid for any bits.
		unsafe {
			#[expect(non_upper_case_globals, reason = "the arms match bindgen's C constant names")]
			match desc.type_ {
				v4l2_frmivaltypes_V4L2_FRMIVAL_TYPE_DISCRETE => Ok(FrameIntervalEnum::Discrete(Fraction::from_raw(
					desc.__bindgen_anon_1.discrete,
				))),
				v4l2_frmivaltypes_V4L2_FRMIVAL_TYPE_CONTINUOUS | v4l2_frmivaltypes_V4L2_FRMIVAL_TYPE_STEPWISE => Ok({
					FrameIntervalEnum::Stepwise(Stepwise {
						min: Fraction::from_raw(desc.__bindgen_anon_1.stepwise.min),
						max: Fraction::from_raw(desc.__bindgen_anon_1.stepwise.max),
						step: Fraction::from_raw(desc.__bindgen_anon_1.stepwise.step),
					})
				}),
				typ => Err(io::Error::new(
					io::ErrorKind::InvalidData,
					format!("unknown frame interval type: {typ}"),
				)),
			}
		}
	}
}

/// A range of frame intervals from `min` to `max` in `step` increments.
#[derive(Debug)]
pub struct Stepwise {
	/// Minimum frame interval (in seconds).
	pub min: Fraction,
	/// Maximum frame interval (in seconds).
	pub max: Fraction,
	/// Frame interval step size (in seconds).
	pub step: Fraction,
}

impl fmt::Display for Stepwise {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{} - {} with step {}", self.min, self.max, self.step)
	}
}
