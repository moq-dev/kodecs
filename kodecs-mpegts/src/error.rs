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
		}
	}
}

impl std::error::Error for Error {}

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

/// Return [`Error::Unsupported`], formatted.
macro_rules! bail_unsupported {
	($($arg:tt)*) => {
		return Err($crate::error::unsupported!($($arg)*))
	};
}

/// Return [`Error::Unsupported`], formatted, unless `cond` holds.
macro_rules! ensure_supported {
	($cond:expr, $($arg:tt)*) => {
		if !$cond {
			$crate::error::bail_unsupported!($($arg)*);
		}
	};
}

pub(crate) use {bail, bail_unsupported, ensure, ensure_supported, malformed, unsupported};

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
