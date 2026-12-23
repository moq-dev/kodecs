use crate::amf0::Amf0SerializationError;
use crate::chunk_io::ChunkSerializationError;
use crate::messages::MessageSerializationError;
use crate::sessions::CodecError;

/// Why an RTMP connection or a call on it failed.
///
/// An error from a `poll_*` method is final: the connection reads nothing more, and later
/// calls fail with [`Error::Ended`]. The others leave the connection as it was.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
	/// The peer opened with something other than plaintext RTMP's version 3.
	#[error("the peer does not speak RTMP version 3")]
	Version,

	/// The peer sent bytes that are not valid RTMP, or that exceed a decoding limit.
	#[error("malformed RTMP from the peer: {0}")]
	Malformed(#[source] Box<dyn std::error::Error + Send + Sync>),

	/// The client sent `connect` without an application name.
	#[error("the client's connect named no application")]
	NoAppName,

	/// The client sent a second `connect`.
	#[error("the client sent a second connect")]
	RepeatedConnect,

	/// The server answered `createStream` without the number of the stream it created.
	#[error("the server's createStream result named no stream")]
	NoStreamId,

	/// The server sent an `onStatus` without a status code.
	#[error("the server's onStatus had no code")]
	NoStatusCode,

	/// The server reported that the publish or playback it had accepted failed.
	#[error("the server ended the stream: {code}: {description}")]
	Status {
		/// The status code, such as `NetStream.Publish.Denied`, or empty when it gave none.
		code: String,
		/// The human-readable reason, or empty when it gave none.
		description: String,
	},

	/// A message to send exceeds RTMP's 24-bit length.
	#[error("a {size}-byte message exceeds RTMP's limit of 16777215")]
	MessageTooLong {
		/// The message's length in bytes.
		size: usize,
	},

	/// A value to send does not fit AMF0.
	#[error("a value to send does not fit AMF0: {0}")]
	Amf0(#[from] Amf0SerializationError),

	/// The peer closed the stream, or withdrew its request before it was answered.
	#[error("the peer closed the stream")]
	Closed,

	/// The connection already finished or failed.
	#[error("the RTMP connection ended")]
	Ended,

	/// [`Io::read`](crate::Io::read) was given more input before the last was polled until
	/// nothing remained.
	#[error("the last input has not been polled")]
	Unpolled,

	/// [`Io::read`](crate::Io::read) was given more input before the replies to the last were
	/// sent.
	#[error("the replies to the last input have not been sent")]
	Unsent,
}

impl From<CodecError> for Error {
	fn from(error: CodecError) -> Self {
		match error {
			CodecError::ChunkDecode(error) => Self::Malformed(error.into()),
			CodecError::MessageDecode(error) => Self::Malformed(error.into()),
			CodecError::ChunkEncode(error) => error.into(),
			CodecError::MessageEncode(error) => error.into(),
		}
	}
}

impl From<ChunkSerializationError> for Error {
	fn from(error: ChunkSerializationError) -> Self {
		match error {
			ChunkSerializationError::MessageTooLong { size } => Self::MessageTooLong { size },
			ChunkSerializationError::SetChunkSizeMessageCreationFailure(error) => error.into(),
			ChunkSerializationError::InvalidMaxChunkSize { .. } => unreachable!("our chunk size is a valid constant"),
		}
	}
}

impl From<MessageSerializationError> for Error {
	fn from(error: MessageSerializationError) -> Self {
		match error {
			MessageSerializationError::Amf0SerializationError(error) => Self::Amf0(error),
			MessageSerializationError::InvalidChunkSize => unreachable!("our chunk size is a valid constant"),
		}
	}
}
