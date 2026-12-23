use std::{io, io::ErrorKind, time::Duration};

use thiserror::Error;

// https://github.com/Haivision/srt/blob/master/docs/API/API-socket-options.md#list-of-options
/// Why a [`Passphrase`](crate::Passphrase) or [`KeySize`](crate::KeySize) can't hold a value.
#[derive(Error, Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum OptionsError {
	/// Passphrase length in bytes outside 10–79.
	#[error("Invalid password length: {0}. The password must be minimum 10 and maximum 79 characters long.")]
	PassphraseLength(usize),
	/// Key length in bytes other than 0, 16, 24 or 32.
	#[error("Invalid encryption key size: {0}. Valid sizes are 16, 24, or 32 bytes.")]
	InvalidKeySize(u16),
}

/// The largest latency the handshake carries: its fields are 16-bit milliseconds.
pub(crate) const MAX_LATENCY: Duration = Duration::from_millis(u16::MAX as u64);

impl From<OptionsError> for io::Error {
	fn from(error: OptionsError) -> Self {
		Self::new(ErrorKind::InvalidInput, error)
	}
}
