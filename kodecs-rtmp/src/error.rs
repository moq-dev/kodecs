use crate::amf0::{Amf0SerializationError, Values};
use crate::api;
use crate::chunk_io::ChunkDeserializationError;
use crate::messages::MessageDeserializationError;

/// Why an RTMP connection or a call on it failed.
///
/// An error from a `poll_*` method is final: the connection reads nothing more, and later
/// calls fail with [`Error::Ended`]. The others leave the connection as it was.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
	/// A bounded protocol buffer could not grow without aborting.
	#[error("RTMP output ran out of memory")]
	OutOfMemory,

	/// The peer opened with something other than plaintext RTMP's version 3.
	#[error("the peer does not speak RTMP version 3")]
	Version,

	/// The peer sent bytes that are not valid RTMP, including an AMF0 value that is truncated or corrupt.
	#[error("malformed RTMP from the peer: {0}")]
	Malformed(#[source] Box<dyn std::error::Error + Send + Sync>),

	/// The peer used a valid RTMP feature this crate does not support.
	#[error("unsupported RTMP feature: {0}")]
	Unsupported(Unsupported),

	/// The connection exhausted a bounded RTMP resource.
	#[error("RTMP limit exceeded: {0}")]
	Limit(Limit),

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

/// An RTMP feature a peer used that this crate does not support.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unsupported {
	/// An AMF0 value of a type this crate does not decode, by its marker byte.
	#[error("AMF0 marker 0x{0:02x}")]
	Amf0Marker(u8),
}

/// A bounded RTMP resource that rejected more peer input.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Limit {
	/// The peer opened more than the connection's retained chunk-stream headers.
	#[error("chunk streams")]
	ChunkStreams,
	/// The peer reserved more incomplete message payload than the connection allows.
	#[error("incomplete messages")]
	IncompleteMessages,
	/// The peer sent more undecoded input than the connection buffers.
	#[error("undecoded input")]
	UndecodedInput,
	/// AMF0 values nested deeper than the decoder allows.
	#[error("AMF0 nesting depth")]
	Amf0Depth,
	/// Replies queued for the peer exceeded the connection's reply budget.
	#[error("pending replies")]
	PendingReplies,
}

impl From<ChunkDeserializationError> for Error {
	fn from(error: ChunkDeserializationError) -> Self {
		let limit = match error {
			ChunkDeserializationError::ChunkStreamLimit => Some(Limit::ChunkStreams),
			ChunkDeserializationError::AssemblyLimit => Some(Limit::IncompleteMessages),
			ChunkDeserializationError::InputLimit => Some(Limit::UndecodedInput),
			_ => None,
		};
		match error {
			ChunkDeserializationError::OutOfMemory => Self::OutOfMemory,
			_ => limit.map_or_else(|| Self::Malformed(error.into()), Self::Limit),
		}
	}
}

impl From<MessageDeserializationError> for Error {
	fn from(error: MessageDeserializationError) -> Self {
		match error {
			#[cfg(any(test, feature = "fuzz"))]
			MessageDeserializationError::OutOfMemory => Self::OutOfMemory,
			MessageDeserializationError::Amf0DeserializationError(
				crate::amf0::Amf0DeserializationError::UnknownMarker {
					marker: marker @ (0x04 | 0x07 | 0x0b..=0x11),
				},
			) => Self::Unsupported(Unsupported::Amf0Marker(marker)),
			MessageDeserializationError::Amf0DeserializationError(
				crate::amf0::Amf0DeserializationError::MaxDepthExceeded,
			) => Self::Limit(Limit::Amf0Depth),
			MessageDeserializationError::Amf0DeserializationError(
				crate::amf0::Amf0DeserializationError::OutOfMemory,
			) => Self::OutOfMemory,
			error => Self::Malformed(error.into()),
		}
	}
}

impl Error {
	/// Why Rattle could not read or answer the message that holds `data`.
	pub(crate) fn fault(fault: api::Fault, data: &[u8]) -> Self {
		use api::MessageError;
		match fault {
			api::Fault::Blocked(why) => Self::blocked(why),
			api::Fault::Chunk(error) => ChunkDeserializationError::from(error).into(),
			api::Fault::NoAppName => Self::NoAppName,
			api::Fault::Version => Self::Version,
			api::Fault::Closed => Self::Closed,
			api::Fault::Amf0(error) => MessageDeserializationError::from(Values::error(data, error)).into(),
			api::Fault::Message(MessageError::OutOfMemory) => Self::OutOfMemory,
			api::Fault::Message(MessageError::Invalid) => MessageDeserializationError::InvalidMessageFormat.into(),
			api::Fault::Message(MessageError::Truncated) => {
				MessageDeserializationError::from(std::io::Error::from(std::io::ErrorKind::UnexpectedEof)).into()
			}
			api::Fault::Encode(error) => Self::Amf0(Amf0SerializationError::encode(error)),
			api::Fault::MessageTooLong(size) => Self::MessageTooLong { size },
			api::Fault::RepeatedConnect => Self::RepeatedConnect,
			api::Fault::NoStreamId => Self::NoStreamId,
			api::Fault::NoStatusCode => Self::NoStatusCode,
		}
	}
}

#[cfg(test)]
mod test;
