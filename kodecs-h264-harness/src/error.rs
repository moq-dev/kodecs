use std::path::PathBuf;

/// Why decoding, reading, or checking a stream failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
	/// The bitstream failed to parse where the harness splits it into access units.
	#[error("bitstream: {0}")]
	Bitstream(#[from] kodecs_h264::Error),

	/// The decoder under test failed.
	#[error("decoder: {0}")]
	Decoder(Box<dyn std::error::Error + Send + Sync>),

	/// The encoder under test failed.
	#[error("encoder: {0}")]
	Encoder(Box<dyn std::error::Error + Send + Sync>),

	/// Measuring quality failed.
	#[error("measuring quality: {0}")]
	Measure(Box<dyn std::error::Error + Send + Sync>),

	/// A codec was given or output something outside the scope it was given, such as a 4:2:2
	/// picture, or an encoder an access unit out of order.
	#[error("unsupported picture: {0}")]
	Unsupported(String),

	/// An input is not where `just fetch` puts it, or `/inputs.txt` lists no such input.
	#[error("{0}")]
	Missing(String),

	/// Reading a file failed.
	#[error("{path}: {source}")]
	Io {
		/// The file.
		path: PathBuf,
		/// What failed.
		source: std::io::Error,
	},

	/// A conformance archive failed to read.
	#[error("{path}: {source}")]
	Zip {
		/// The archive.
		path: PathBuf,
		/// What failed.
		source: zip::result::ZipError,
	},

	/// A decoded picture differs from the reference output.
	#[error("picture {picture} differs from the reference: {detail}")]
	Mismatch {
		/// The picture's index in output order.
		picture: usize,
		/// Where it differs.
		detail: String,
	},

	/// The decoder output a different number of pictures than the stream has access units.
	#[error("decoded {decoded} pictures from {expected} access units")]
	Count {
		/// Pictures the decoder output.
		decoded: usize,
		/// The stream's access units, each coding one picture.
		expected: usize,
	},
}

/// A [`Result`](std::result::Result) whose error is [`Error`].
pub type Result<T> = std::result::Result<T, Error>;
