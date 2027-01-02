use bitflags::bitflags;
use std::{fmt, mem};

use crate::fraction::Fraction;
use crate::sys::*;

bitflags! {
	/// Streaming-parameter capabilities (`V4L2_CAP_*` in `v4l2_captureparm`);
	/// unknown bits from a newer kernel are kept.
	#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
	pub struct Capabilities: u32 {
		/// The driver honors a requested frame interval
		const TIME_PER_FRAME    = 0x1000;
	}
}

impl From<u32> for Capabilities {
	fn from(caps: u32) -> Self {
		Self::from_bits_retain(caps)
	}
}

impl From<Capabilities> for u32 {
	fn from(capabilities: Capabilities) -> Self {
		capabilities.bits()
	}
}

impl fmt::Display for Capabilities {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Debug::fmt(self, f)
	}
}

bitflags! {
	/// Capture modes (`V4L2_MODE_*`); unknown bits from a newer kernel are kept.
	#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
	pub struct Modes: u32 {
		/// High-quality still imaging, which may lower the frame rate
		const HIGH_QUALITY      = 0x1000;
	}
}

impl From<u32> for Modes {
	fn from(caps: u32) -> Self {
		Self::from_bits_retain(caps)
	}
}

impl From<Modes> for u32 {
	fn from(modes: Modes) -> Self {
		modes.bits()
	}
}

impl fmt::Display for Modes {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Debug::fmt(self, f)
	}
}

#[derive(Debug, Copy, Clone)]
/// Capture streaming parameters, negotiated with
/// [`Device::set_params`](crate::Device::set_params).
#[non_exhaustive]
pub struct Parameters {
	/// What the driver supports; ignored when setting
	pub capabilities: Capabilities,
	/// The capture mode
	pub modes: Modes,
	/// Seconds between frames, honored only with [`Capabilities::TIME_PER_FRAME`]
	pub interval: Fraction,
}

impl Parameters {
	/// A request for frames `frac` seconds apart, with no capture mode.
	pub fn new(frac: Fraction) -> Self {
		Parameters {
			capabilities: Capabilities::from(0),
			modes: Modes::from(0),
			interval: frac,
		}
	}
}

impl fmt::Display for Parameters {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		writeln!(f, "capabilities : {}", self.capabilities)?;
		writeln!(f, "modes        : {}", self.modes)?;
		writeln!(f, "interval     : {} [s]", self.interval)?;
		Ok(())
	}
}

impl Parameters {
	pub(crate) fn from_raw(params: v4l2_captureparm) -> Self {
		Self {
			capabilities: Capabilities::from(params.capability),
			modes: Modes::from(params.capturemode),
			interval: Fraction::new(params.timeperframe.numerator, params.timeperframe.denominator),
		}
	}

	pub(crate) fn to_raw(self) -> v4l2_captureparm {
		v4l2_captureparm {
			capability: self.capabilities.into(),
			capturemode: self.modes.into(),
			timeperframe: v4l2_fract {
				numerator: self.interval.numerator,
				denominator: self.interval.denominator,
			},
			// SAFETY: `v4l2_captureparm` is integers, valid as zeros.
			..unsafe { mem::zeroed() }
		}
	}
}
