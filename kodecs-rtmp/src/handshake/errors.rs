//! Errors that can occur during the handshaking process

use thiserror::Error;

/// Data pertaining to errors that occurred during the handshaking process.
/// Enumeration that represents the various errors that can occur during the handshaking process
#[derive(Error, Debug)]
pub enum HandshakeError {
	/// The RTMP specification requires the first byte in the handshake process to start with a
	/// 3, so this error is encountered if any other value is in the first byte.
	#[error("First byte of the handshake did not start with a 3")]
	BadVersionId,

	/// This is encountered if we try to keep progressing on a handshake handler that has already
	/// completed a successful handshake.
	#[error("Attempted to continue handshake process after completing handshake")]
	HandshakeAlreadyCompleted,

	/// The packet 1 we receive may be one of two formats (digest at position 8 or 772).  There
	/// is no known way to know which one to expect, so both are tested for.  This error is returned
	/// when packet 1 does not match either of the messages (and most likely is a bad handshake).
	#[error("No known message format could be determined from the received packet 1")]
	UnknownPacket1Format,
}
