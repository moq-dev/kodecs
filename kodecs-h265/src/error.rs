/// Why a NAL unit failed to parse.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
	/// The NAL unit ended before a syntax element it requires.
	Eof,

	/// An exp-Golomb code was longer than 32 bits.
	Golomb,

	/// A syntax element was outside the range the specification allows.
	Range {
		/// The value read.
		value: i64,
		/// The smallest allowed value.
		min: i64,
		/// The largest allowed value.
		max: i64,
	},

	/// A value does not fit the field it is read into.
	Fit(i64),

	/// A syntax element broke a constraint of the specification.
	Invalid(&'static str),

	/// The bitstream uses a feature this crate does not parse.
	Unsupported(&'static str),

	/// The NAL unit is not of the type the call parses.
	NalType(crate::NaluType),

	/// A picture parameter set names a sequence parameter set the parser has not seen.
	MissingSps(u8),

	/// A slice names a picture parameter set the parser has not seen.
	MissingPps(u8),

	/// No Annex B start code was found.
	NoStartCode,

	/// The NAL unit is larger than the caller's byte budget.
	Budget,

	/// The picture is larger than its level allows (A.4.1).
	Level,
}

/// A result using this crate's [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

impl std::fmt::Display for Error {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Eof => f.write_str("the NAL unit ended early"),
			Self::Golomb => f.write_str("exp-Golomb code too long"),
			Self::Range { value, min, max } => write!(f, "{value} is outside {min}..={max}"),
			Self::Fit(value) => write!(f, "{value} does not fit its field"),
			Self::Invalid(value) => write!(f, "invalid {value}"),
			Self::Unsupported(value) => write!(f, "unsupported {value}"),
			Self::NalType(value) => write!(f, "unexpected NAL unit type {value:?}"),
			Self::MissingSps(value) => write!(f, "missing SPS {value}"),
			Self::MissingPps(value) => write!(f, "missing PPS {value}"),
			Self::NoStartCode => f.write_str("no start code"),
			Self::Budget => f.write_str("the NAL unit exceeds the byte budget"),
			Self::Level => f.write_str("the picture exceeds its level's limits"),
		}
	}
}

impl std::error::Error for Error {}
