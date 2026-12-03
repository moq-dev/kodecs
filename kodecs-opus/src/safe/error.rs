/// Why an Opus call failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
	/// An argument was out of range, such as a sample rate Opus does not code.
	#[error("invalid argument")]
	BadArg,
	/// The output buffer was too small for the result.
	#[error("buffer too small")]
	BufferTooSmall,
	/// The codec failed internally.
	#[error("internal error")]
	Internal,
	/// The packet is corrupt or uses an unsupported configuration.
	#[error("corrupted stream")]
	InvalidPacket,
	/// The request is not implemented.
	#[error("request not implemented")]
	Unimplemented,
	/// The encoder or decoder state is invalid.
	#[error("invalid state")]
	InvalidState,
	/// An allocation failed.
	#[error("memory allocation failed")]
	AllocFail,
}
