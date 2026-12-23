use std::{
	convert::TryFrom,
	fmt::{self, Debug, Display, Formatter},
};

use super::*;

/// This endpoint's media role on a connection using shared HaiCrypt keys.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum MediaDirection {
	/// Encrypt outgoing media only.
	Send,
	/// Decrypt incoming media only.
	#[default]
	Receive,
}

/// A connection's passphrase, media direction, and AES key size policy.
///
/// As in libsrt, an encrypted listener that sends uses the caller's key material and
/// starting sequence number. Stock libsrt advertises both TSBPD directions. If a peer
/// sends against the configured direction, the connection closes on receipt, but packets
/// already sent in both directions can share an AES-CTR keystream. The same exposure
/// exists across sessions whenever the caller's key material and sequence numbers overlap.
/// Retirement protects the same caller identity at the same address while its cookie
/// is valid. A different address or caller identity falls outside that guard. Reuse reveals the XOR of overlapping plaintexts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Encryption {
	/// Local direction of encrypted media.
	pub direction: MediaDirection,
	/// AES key length to generate as a caller or minimum length to accept as a listener.
	/// [`KeySize::Unspecified`] generates AES-128 or accepts any supported length.
	pub key_size: KeySize,
	/// Shared secret used to protect the media keys.
	pub passphrase: Passphrase,
}

// https://github.com/Haivision/srt/blob/master/docs/API/API-socket-options.md#srto_passphrase
/// Shared UTF-8 secret. Conversion rejects lengths outside 10–79 bytes.
#[derive(Clone, Eq, PartialEq)]
pub struct Passphrase(String);

impl TryFrom<String> for Passphrase {
	type Error = OptionsError;

	fn try_from(value: String) -> Result<Self, Self::Error> {
		if !(10..=79).contains(&value.len()) {
			return Err(OptionsError::PassphraseLength(value.len()));
		}
		Ok(Passphrase(value))
	}
}

impl Passphrase {
	/// Borrow the unredacted UTF-8 bytes of the secret.
	pub fn as_bytes(&self) -> &[u8] {
		self.0.as_bytes()
	}
}

impl Drop for Passphrase {
	fn drop(&mut self) {
		zeroize::Zeroize::zeroize(&mut self.0);
	}
}

impl Display for Passphrase {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		Debug::fmt(self, f)
	}
}

impl Debug for Passphrase {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		f.debug_struct("Passphrase").finish()
	}
}

// https://github.com/Haivision/srt/blob/master/docs/API/API-socket-options.md#srto_pbkeylen
/// AES key length for callers and minimum accepted length for listeners. Conversion accepts 0, 16, 24 or 32 bytes.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Default)]
pub enum KeySize {
	/// Generate AES-128 as a caller or accept any supported size as a listener.
	#[default]
	Unspecified,
	/// Use a 16-byte key.
	AES128,
	/// Use a 24-byte key.
	AES192,
	/// Use a 32-byte key.
	AES256,
}

impl KeySize {
	/// Return the configured byte count, or zero for [`Self::Unspecified`].
	pub fn as_raw(self) -> u8 {
		use KeySize::*;
		match self {
			Unspecified => 0,
			AES128 => 16,
			AES192 => 24,
			AES256 => 32,
		}
	}

	/// Return the byte count for key generation, defaulting to 16.
	pub fn as_usize(self) -> usize {
		use KeySize::*;
		match self {
			Unspecified => 16,
			AES128 => 16,
			AES192 => 24,
			AES256 => 32,
		}
	}
}

impl TryFrom<u16> for KeySize {
	type Error = OptionsError;

	fn try_from(value: u16) -> Result<Self, OptionsError> {
		use KeySize::*;
		match value {
			0 => Ok(Unspecified),
			16 => Ok(AES128),
			24 => Ok(AES192),
			32 => Ok(AES256),
			value => Err(OptionsError::InvalidKeySize(value)),
		}
	}
}

#[cfg(test)]
mod test;
