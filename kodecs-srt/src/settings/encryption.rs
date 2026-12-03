use std::fmt::{self, Debug, Display, Formatter};

pub(crate) use crate::{
	options::{KeySize, MediaDirection, Passphrase},
	packet::KeyingMaterialMessage,
	protocol::encryption::stream::{KeyMaterialError, StreamEncryptionKeys},
};

/// A connection's passphrase, and the key size it generates keys at when it sends them first.
///
/// As in libsrt, an encrypted listener that sends uses the caller's key material and
/// starting sequence number. Stock libsrt advertises both TSBPD directions. If a peer
/// sends against the configured direction, the connection closes on receipt, but packets
/// already sent in both directions can share an AES-CTR keystream. The same exposure
/// exists across sessions whenever the caller's key material and sequence numbers overlap.
/// Retirement protects the same caller identity at the same address while its cookie
/// is valid. A different address or caller identity falls outside that guard. Reuse reveals the XOR of overlapping plaintexts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeySettings {
	pub direction: MediaDirection,
	pub key_size: KeySize,
	pub passphrase: Passphrase,
}

// https://datatracker.ietf.org/doc/html/draft-sharabayko-srt-00#section-6
// https://github.com/Haivision/srt/blob/master/docs/features/encryption.md
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct KeyMaterialRefreshSettings {
	period: usize,
	pre_announcement_period: usize,
}

impl Default for KeyMaterialRefreshSettings {
	fn default() -> Self {
		Self {
			pre_announcement_period: 4_000,
			period: 1 << 25,
		}
	}
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct KeyMaterialRefreshSettingsError(usize, usize);

impl Display for KeyMaterialRefreshSettingsError {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		write!(
			f,
			"KM Refresh Period ({}) must be below 2^31 and at least twice the nonzero KM Pre Announce Period ({}).",
			self.0, self.1
		)
	}
}

impl KeyMaterialRefreshSettings {
	pub(crate) fn new(period: usize, pre_announcement_period: usize) -> Result<Self, KeyMaterialRefreshSettingsError> {
		match period.checked_div(pre_announcement_period) {
			Some(ratio) if ratio >= 2 && period < crate::packet::SeqNumber::MAX as usize => Ok(Self {
				period,
				pre_announcement_period,
			}),
			_ => Err(KeyMaterialRefreshSettingsError(period, pre_announcement_period)),
		}
	}

	/// KM Refresh Period specifies the number of packets to be sent before switching to the
	/// new SEK.
	pub(crate) fn period(&self) -> usize {
		self.period
	}

	/// KM Pre-Announcement Period specifies when a new key is announced, in packets before the
	/// switch. The same value is used to decommission the old key after it.
	pub(crate) fn pre_announcement_period(&self) -> usize {
		self.pre_announcement_period
	}
}

/// An encrypted connection's keys and key refresh schedule.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CipherSettings {
	pub(crate) direction: MediaDirection,
	pub(crate) key_refresh: KeyMaterialRefreshSettings,
	pub(crate) stream_keys: StreamEncryptionKeys,
}

impl CipherSettings {
	/// New random keys, for the side that sends them first.
	pub(crate) fn new_random(key_settings: &KeySettings, km_refresh: &KeyMaterialRefreshSettings) -> Self {
		Self {
			direction: key_settings.direction,
			key_refresh: km_refresh.clone(),
			stream_keys: StreamEncryptionKeys::new_random(&key_settings.passphrase, key_settings.key_size),
		}
	}

	/// The keys a peer sent, at whatever size it chose, as libsrt's responder takes them.
	pub(crate) fn new(
		settings: &KeySettings,
		km_refresh: &KeyMaterialRefreshSettings,
		key_material: &KeyingMaterialMessage,
	) -> Result<Self, KeyMaterialError> {
		Ok(Self {
			direction: settings.direction,
			stream_keys: StreamEncryptionKeys::unwrap_from(&settings.passphrase, key_material)?,
			key_refresh: km_refresh.clone(),
		})
	}

	pub(crate) fn wrap_keying_material(&self) -> Option<KeyingMaterialMessage> {
		self.stream_keys.wrap()
	}
}
