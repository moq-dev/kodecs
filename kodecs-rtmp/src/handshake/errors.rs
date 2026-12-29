//! Errors that can occur during the handshaking process

use thiserror::Error;

/// Enumeration that represents the errors that can occur during the handshaking process.
#[derive(Error, Debug)]
pub(crate) enum HandshakeError {
	/// The RTMP specification requires the first byte in the handshake process to start with a
	/// 3, so this error is encountered if any other value is in the first byte.
	#[error("First byte of the handshake did not start with a 3")]
	BadVersionId,
	/// A bounded handshake buffer could not grow.
	#[error("the RTMP handshake ran out of memory")]
	OutOfMemory,
}
