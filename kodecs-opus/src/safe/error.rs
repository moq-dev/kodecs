/// Why an Opus call failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
	/// An argument was out of range, such as a sample rate Opus does not code.
	BadArg,
	/// The output buffer was too small for the result.
	BufferTooSmall,
	/// The codec failed internally.
	Internal,
	/// The packet is corrupt or uses an unsupported configuration.
	InvalidPacket,
	/// The request is not implemented.
	Unimplemented,
	/// The encoder or decoder state is invalid.
	InvalidState,
	/// An allocation failed.
	AllocFail,
}

impl std::fmt::Display for Error {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		let message = match self {
			Self::BadArg => "invalid argument",
			Self::BufferTooSmall => "buffer too small",
			Self::Internal => "internal error",
			Self::InvalidPacket => "corrupted stream",
			Self::Unimplemented => "request not implemented",
			Self::InvalidState => "invalid state",
			Self::AllocFail => "memory allocation failed",
		};
		f.write_str(message)
	}
}

impl std::error::Error for Error {}
