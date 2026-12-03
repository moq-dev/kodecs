use crate::src::opus_defines::{
	OPUS_ALLOC_FAIL, OPUS_BAD_ARG, OPUS_BUFFER_TOO_SMALL, OPUS_INVALID_PACKET, OPUS_INVALID_STATE, OPUS_UNIMPLEMENTED,
};

use crate::Error;

impl Error {
	/// The error a negative libopus return code names.
	fn from_code(code: i32) -> Self {
		match code {
			OPUS_BAD_ARG => Self::BadArg,
			OPUS_BUFFER_TOO_SMALL => Self::BufferTooSmall,
			OPUS_INVALID_PACKET => Self::InvalidPacket,
			OPUS_UNIMPLEMENTED => Self::Unimplemented,
			OPUS_INVALID_STATE => Self::InvalidState,
			OPUS_ALLOC_FAIL => Self::AllocFail,
			// OPUS_INTERNAL_ERROR, and any code libopus 1.3.1 never returns.
			_ => Self::Internal,
		}
	}

	/// `Ok` with a libopus return value that is not an error code.
	pub(crate) fn check(code: i32) -> Result<i32, Self> {
		if code < 0 {
			Err(Self::from_code(code))
		} else {
			Ok(code)
		}
	}
}
