/// An invalid field, unsupported transport, or missing program.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Error {
	/// A program must be selected from this multiplex.
	MultiplePrograms {
		/// The program numbers the PAT lists, in PAT order.
		programs: Vec<u16>,
	},

	/// The PAT does not list the program the import was told to take.
	MissingProgram {
		/// The selected program number.
		program: u16,
		/// The program numbers the PAT lists, in PAT order.
		programs: Vec<u16>,
	},

	/// A malformed transport or elementary stream field.
	Malformed(String),

	/// The input is well-formed but needs what this import or export does not carry, such as a
	/// codec, a layout change, or more buffer or rate than its configuration allows.
	Unsupported(String),

	/// No tables or explicit selection identified the program clock.
	MissingClock {
		/// What ended the search for the program clock.
		when: &'static str,
	},
	/// The wire stride is incompatible with 188-byte packets.
	PacketSize(usize),
	/// Input did not contain whole packets aligned on sync bytes.
	InvalidObject,

	/// Video timing could not parse an elementary-stream unit needed to derive a timestamp.
	VideoTiming {
		/// The part of the elementary stream that failed.
		kind: VideoTimingKind,
		/// The parser's detail, retained for diagnostics.
		detail: String,
	},

	/// A video access unit has no timestamp anchor from which to derive its presentation time.
	MissingTimestampAnchor,

	/// A bounded MPEG-TS staging resource was exhausted.
	Limit(LimitKind),

	/// The allocator refused memory to the crate's core.
	OutOfMemory,
}

impl std::fmt::Display for Error {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::MultiplePrograms { programs } => write!(
				f,
				"transport stream carries {} programs ({})",
				programs.len(),
				list(programs)
			),
			Self::MissingProgram { program, programs } => write!(
				f,
				"transport stream has no program {program}; its PAT lists {}",
				list(programs)
			),
			Self::Malformed(error) | Self::Unsupported(error) => f.write_str(error),
			Self::MissingClock { when } => write!(f, "{when} without a declared PCR PID or a PMT naming one"),
			Self::PacketSize(size) => write!(f, "transport stream uses {size}-byte packets, expected 188"),
			Self::InvalidObject => f.write_str("expected whole 188-byte packets starting with sync bytes"),
			Self::VideoTiming { kind, detail } => write!(f, "video timing {kind}: {detail}"),
			Self::MissingTimestampAnchor => f.write_str("TS video access unit has no timestamp anchor"),
			Self::Limit(kind) => write!(f, "MPEG-TS limit exceeded: {kind}"),
			Self::OutOfMemory => f.write_str("out of memory"),
		}
	}
}

impl std::error::Error for Error {}

/// The part of an elementary stream that failed while MPEG-TS timing was being derived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum VideoTimingKind {
	/// A sequence or picture parameter set could not be parsed or retained.
	ParameterSet,
	/// A slice header or Annex B split failed, picture-order counting overflowed, or the first
	/// picture-bearing slice was missing.
	SliceHeader,
	/// No picture-bearing slice was present in the access unit.
	MissingPicture,
	/// The stream uses a multilayer timing feature this crate does not support.
	UnsupportedMultilayer,
}

impl std::fmt::Display for VideoTimingKind {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str(match self {
			Self::ParameterSet => "parameter set",
			Self::SliceHeader => "slice header",
			Self::MissingPicture => "missing picture",
			Self::UnsupportedMultilayer => "unsupported multilayer timing",
		})
	}
}

impl std::error::Error for VideoTimingKind {}

/// A bounded MPEG-TS resource that rejected more input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LimitKind {
	/// Bytes staged between PCR samples exceeded the release-clock budget.
	ReleaseClockBuffer,
	/// Bytes retained while waiting for a PES boundary or timestamp exceeded the program budget.
	StagedBytes,
	/// Retained packets, sections, or timestamp owners exceeded the program budget.
	StagedUnits,
}

impl std::fmt::Display for LimitKind {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str(match self {
			Self::ReleaseClockBuffer => "too much data between PCR samples",
			Self::StagedBytes => "too many staged bytes",
			Self::StagedUnits => "too many staged units",
		})
	}
}

impl std::error::Error for LimitKind {}

/// A result whose failure is a TS [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;

fn list(programs: &[u16]) -> String {
	programs.iter().map(u16::to_string).collect::<Vec<_>>().join(", ")
}

/// [`Error::Malformed`], formatted.
macro_rules! malformed {
	($($arg:tt)*) => {
		$crate::Error::Malformed(format!($($arg)*))
	};
}

/// [`Error::Unsupported`], formatted.
macro_rules! unsupported {
	($($arg:tt)*) => {
		$crate::Error::Unsupported(format!($($arg)*))
	};
}

/// Return [`Error::Malformed`], formatted.
macro_rules! bail {
	($($arg:tt)*) => {
		return Err($crate::error::malformed!($($arg)*))
	};
}

/// Return [`Error::Malformed`], formatted, unless `cond` holds.
macro_rules! ensure {
	($cond:expr, $($arg:tt)*) => {
		if !$cond {
			$crate::error::bail!($($arg)*);
		}
	};
}

pub(crate) use {bail, ensure, malformed, unsupported};

impl From<crate::engine::OutOfMemory> for Error {
	fn from(_: crate::engine::OutOfMemory) -> Self {
		Self::OutOfMemory
	}
}

/// What the core returned, where the API has no way to report a refused allocation: that aborts, as
/// one of `std`'s collections does.
pub(crate) fn allocated<T>(result: Result<T, crate::engine::OutOfMemory>) -> T {
	result.unwrap_or_else(|_| std::alloc::handle_alloc_error(std::alloc::Layout::new::<u8>()))
}

/// A missing value as [`Error::Malformed`].
pub(crate) trait Context<T> {
	/// `msg` when the value is missing.
	fn context(self, msg: &str) -> Result<T>;
}

impl<T> Context<T> for Option<T> {
	fn context(self, msg: &str) -> Result<T> {
		self.ok_or_else(|| Error::Malformed(msg.to_string()))
	}
}
