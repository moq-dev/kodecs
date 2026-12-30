use crate::ParseError;

impl std::fmt::Display for ParseError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Eof => f.write_str("the NAL unit ended early"),
			Self::Golomb => f.write_str("exp-Golomb code too long"),
			Self::Range(value, min, max) => write!(f, "{value} is outside {min}..={max}"),
			Self::Fit(value) => write!(f, "{value} does not fit its field"),
			Self::Invalid(value) => write!(f, "invalid {value}"),
			Self::Unsupported(value) => write!(f, "unsupported {value}"),
			Self::NalType(value) => write!(f, "unexpected NAL unit type {value:?}"),
			Self::MissingSps(value) => write!(f, "missing SPS {value}"),
			Self::MissingPps(value) => write!(f, "missing PPS {value}"),
			Self::Budget => f.write_str("the NAL unit, or the PPSs waiting for an SPS, exceed the byte budget"),
			Self::Level => f.write_str("the picture exceeds its level's limits"),
			Self::OutOfMemory => f.write_str("out of memory"),
		}
	}
}

impl std::error::Error for ParseError {}
