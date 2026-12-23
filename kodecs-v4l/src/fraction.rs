use crate::sys::*;
use std::fmt;

#[derive(Debug, Default, Clone, Copy)]
/// A fraction such as a frame interval in seconds, where `1/30` is 30 frames per second.
pub struct Fraction {
	/// The number above the line
	pub numerator: u32,
	/// The number below the line
	pub denominator: u32,
}

impl Fraction {
	/// The fraction `num / denom`.
	pub fn new(num: u32, denom: u32) -> Self {
		Fraction {
			numerator: num,
			denominator: denom,
		}
	}
}

impl fmt::Display for Fraction {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}/{}", self.numerator, self.denominator)
	}
}

impl Fraction {
	pub(crate) fn from_raw(frac: v4l2_fract) -> Self {
		Self {
			numerator: frac.numerator,
			denominator: frac.denominator,
		}
	}

	pub(crate) fn to_raw(self) -> v4l2_fract {
		v4l2_fract {
			numerator: self.numerator,
			denominator: self.denominator,
		}
	}
}
