use crate::sessions::{ClientState, CodecError};
use thiserror::Error;

/// An error processing an RTMP client session.
#[derive(Debug, Error)]
pub enum ClientSessionError {
	/// A chunk or message could not be decoded or encoded.
	#[error(transparent)]
	Codec(#[from] CodecError),

	/// Encountered if a connection request is made while we are already connected
	#[error("A connection request was attempted while this session is already in a connected state")]
	CantConnectWhileAlreadyConnected,

	/// Encountered if a request is made, or a response is received for a request while the
	/// client session is not in a valid state for that purpose.
	#[error("The request could not be performed while the session is in the {current_state:?} state")]
	SessionInInvalidState { current_state: ClientState },

	/// Encountered when attempting to send a message that requires having an active stream
	/// opened but none is marked down.  This is almost always a bug with the `ClientSession` as
	/// this means we are in a valid state (e.g. `Playing` or `Publishing`) yet we never recorded
	/// what stream id we are publishing/playing on.
	#[error("No known stream id is active to perform publish/playback actions on")]
	NoKnownActiveStreamIdWhenRequired,

	/// Encountered when the client requests a stream be created and the server rejects the command
	#[error("An attempt to create a stream on the server failed")]
	CreateStreamFailed,

	/// A response to a `createStream` request should have a numeric as the first parameter
	/// in the additional values property of the amf0 command.  This error is thrown if this is
	/// not present.  Without a stream ID we have no way to know what stream to communicate with
	/// for playback/publishing messages.
	#[error("The server sent a create stream success result without a stream id")]
	CreateStreamResponseHadNoStreamNumber,

	/// When the server sends and `onStatus` message, it is expected that the additional arguments
	/// contains a single value representing an amf0 object.  This is required because the object
	/// should have a `code` property that says the type of operation the status is for.
	#[error("The server sent an onStatus message with invalid arguments")]
	InvalidOnStatusArguments,
}
