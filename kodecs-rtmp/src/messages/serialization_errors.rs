use crate::amf0::Amf0SerializationError;
use thiserror::Error;

/// Error state when serialization errors occur
/// Enumeration that represents the various errors that may occur while trying to
/// serialize a RTMP message into a raw RTMP payload.
#[derive(Debug, Error)]
pub(crate) enum MessageSerializationError {
	/// A bounded message buffer could not grow without aborting.
	#[error("RTMP message output ran out of memory")]
	OutOfMemory,

	/// An invalid chunk size value was provided
	#[error("Cannot serialize a SetChunkSize message with a size outside 1..=2147483647")]
	InvalidChunkSize,

	/// The values provided could not be serialized into valid AMF0 encoded data
	#[error("The values provided could not be serialized into valid AMF0 encoded data")]
	Amf0SerializationError(#[from] Amf0SerializationError),
}
