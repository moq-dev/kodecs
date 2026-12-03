use std::fmt;

use crate::sys::*;

#[derive(Debug)]
pub enum FrameSizeEnum {
	Discrete(Discrete),
	Stepwise(Stepwise),
}

impl fmt::Display for FrameSizeEnum {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			FrameSizeEnum::Discrete(val) => write!(f, "Discrete({})", val)?,
			FrameSizeEnum::Stepwise(val) => write!(f, "Stepwise({})", val)?,
		}

		Ok(())
	}
}

impl TryFrom<v4l2_frmsizeenum> for FrameSizeEnum {
	type Error = String;

	fn try_from(desc: v4l2_frmsizeenum) -> Result<Self, Self::Error> {
		unsafe {
			// Unsafe because of access to union __bindgen_anon_1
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
				typ => Err(format!("Unknown frame size type: {}", typ)),
			}
		}
	}
}

#[derive(Debug)]
pub struct Discrete {
	/// Width of the frame (in pixels).
	pub width: u32,
	/// Height of the frame (in pixels).
	pub height: u32,
}

impl fmt::Display for Discrete {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}x{}", self.width, self.height)?;
		Ok(())
	}
}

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
		)?;
		Ok(())
	}
}
