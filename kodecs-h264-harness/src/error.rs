use std::path::PathBuf;

/// Why decoding, reading, or checking a stream failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
	/// The bitstream failed to parse where the harness splits it into access units.
	Bitstream(kodecs_h264::Error),

	/// The decoder under test failed.
	Decoder(Box<dyn std::error::Error + Send + Sync>),

	/// The encoder under test failed.
	Encoder(Box<dyn std::error::Error + Send + Sync>),

	/// Measuring quality failed.
	Measure(Box<dyn std::error::Error + Send + Sync>),

	/// A codec was given or output something outside the scope it was given, such as a 4:2:2
	/// picture, or an encoder an access unit out of order.
	Unsupported(String),

	/// An input is not where `just fetch` puts it, or no manifest in `/inputs/` lists it.
	Missing(String),

	/// Reading a file failed.
	Io {
		/// The file.
		path: PathBuf,
		/// What failed.
		source: std::io::Error,
	},

	/// A conformance archive failed to read.
	Zip {
		/// The archive.
		path: PathBuf,
		/// What failed.
		source: rawzip::Error,
	},

	/// A decoded picture differs from the reference output.
	Mismatch {
		/// The picture's index in output order.
		picture: usize,
		/// Where it differs.
		detail: String,
	},

	/// The decoder output a different number of pictures than the stream has access units.
	Count {
		/// Pictures the decoder output.
		decoded: usize,
		/// The stream's access units, each coding one picture.
		expected: usize,
	},
}

impl From<kodecs_h264::Error> for Error {
	fn from(error: kodecs_h264::Error) -> Self {
		Self::Bitstream(error)
	}
}

impl std::fmt::Display for Error {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Bitstream(error) => write!(f, "bitstream: {error}"),
			Self::Decoder(error) => write!(f, "decoder: {error}"),
			Self::Encoder(error) => write!(f, "encoder: {error}"),
			Self::Measure(error) => write!(f, "measuring quality: {error}"),
			Self::Unsupported(error) => write!(f, "unsupported picture: {error}"),
			Self::Missing(error) => f.write_str(error),
			Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
			Self::Zip { path, source } => write!(f, "{}: {source}", path.display()),
			Self::Mismatch { picture, detail } => {
				write!(f, "picture {picture} differs from the reference: {detail}")
			}
			Self::Count { decoded, expected } => {
				write!(f, "decoded {decoded} pictures from {expected} access units")
			}
		}
	}
}

impl std::error::Error for Error {
	fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
		match self {
			Self::Bitstream(error) => Some(error),
			Self::Io { source, .. } => Some(source),
			Self::Zip { source, .. } => Some(source),
			Self::Decoder(_)
			| Self::Encoder(_)
			| Self::Measure(_)
			| Self::Unsupported(_)
			| Self::Missing(_)
			| Self::Mismatch { .. }
			| Self::Count { .. } => None,
		}
	}
}

/// A [`Result`](std::result::Result) whose error is [`Error`].
pub type Result<T> = std::result::Result<T, Error>;
