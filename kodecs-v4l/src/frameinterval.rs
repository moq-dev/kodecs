use std::fmt;

use crate::fraction::Fraction;
use crate::sys::*;

#[derive(Debug)]
pub enum FrameIntervalEnum {
	Discrete(Fraction),
	Stepwise(Stepwise),
}

impl fmt::Display for FrameIntervalEnum {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			FrameIntervalEnum::Discrete(val) => write!(f, "Discrete({})", val)?,
			FrameIntervalEnum::Stepwise(val) => write!(f, "Stepwise({})", val)?,
		}

		Ok(())
	}
}

impl TryFrom<v4l2_frmivalenum> for FrameIntervalEnum {
	type Error = String;

	fn try_from(desc: v4l2_frmivalenum) -> Result<Self, Self::Error> {
		unsafe {
			// Unsafe because of access to union __bindgen_anon_1
			#[expect(non_upper_case_globals, reason = "the arms match bindgen's C constant names")]
			match desc.type_ {
				v4l2_frmivaltypes_V4L2_FRMIVAL_TYPE_DISCRETE => Ok(FrameIntervalEnum::Discrete(Fraction::from(
					desc.__bindgen_anon_1.discrete,
				))),
				v4l2_frmivaltypes_V4L2_FRMIVAL_TYPE_CONTINUOUS | v4l2_frmivaltypes_V4L2_FRMIVAL_TYPE_STEPWISE => Ok({
					FrameIntervalEnum::Stepwise(Stepwise {
						min: Fraction::from(desc.__bindgen_anon_1.stepwise.min),
						max: Fraction::from(desc.__bindgen_anon_1.stepwise.max),
						step: Fraction::from(desc.__bindgen_anon_1.stepwise.step),
					})
				}),
				typ => Err(format!("Unknown frame interval type: {}", typ)),
			}
		}
	}
}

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
		write!(f, "{} - {} with step {}", self.min, self.max, self.step)?;
		Ok(())
	}
}
