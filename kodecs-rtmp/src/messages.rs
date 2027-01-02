//! A whole message off the wire. Rattle decodes and answers it, so only tests own one's fields.

mod deserialization_errors;
#[cfg(any(test, feature = "fuzz"))]
mod owned;

pub(crate) use self::deserialization_errors::MessageDeserializationError;
#[cfg(any(test, feature = "fuzz"))]
pub(crate) use self::owned::{PeerBandwidthLimitType, RtmpMessage, UserControlEvent};
#[cfg(any(test, feature = "fuzz"))]
use crate::time::RtmpTimestamp;
#[cfg(any(test, feature = "fuzz"))]
use bytes::Bytes;

/// A message between chunks and a session, in either direction.
#[cfg(any(test, feature = "fuzz"))]
#[derive(Debug, PartialEq)]
pub(crate) struct MessagePayload {
	pub(crate) timestamp: RtmpTimestamp,
	/// The RTMP message type ID, such as 8 for audio or 20 for an AMF0 command.
	pub(crate) type_id: u8,
	/// The message stream ID: 0 for connection control, or a stream `createStream` returned.
	pub(crate) message_stream_id: u32,
	pub(crate) data: Bytes,
}

#[cfg(test)]
mod test;
