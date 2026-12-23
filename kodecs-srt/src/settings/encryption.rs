pub(crate) use crate::{
	options::{Encryption, MediaDirection},
	packet::KeyingMaterialMessage,
	protocol::encryption::stream::{KeyMaterialError, StreamEncryptionKeys},
	rng::Rng,
};

// https://datatracker.ietf.org/doc/html/draft-sharabayko-srt-00#section-6
// https://github.com/Haivision/srt/blob/master/docs/features/encryption.md
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) struct KeyMaterialRefreshSettings {
	period: usize,
	pre_announcement_period: usize,
}

impl Default for KeyMaterialRefreshSettings {
	fn default() -> Self {
		// libsrt's SRTO_KMREFRESHRATE and SRTO_KMPREANNOUNCE defaults.
		Self {
			period: 1 << 24,
			pre_announcement_period: 1 << 12,
		}
	}
}

impl KeyMaterialRefreshSettings {
	/// A schedule other than libsrt's default, or `None` unless `period` is below 2^31 and at least
	/// twice a nonzero `pre_announcement_period`.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn new(period: usize, pre_announcement_period: usize) -> Option<Self> {
		let announces = period.checked_div(pre_announcement_period)? >= 2;
		(announces && period < crate::packet::SeqNumber::MAX as usize).then_some(Self {
			period,
			pre_announcement_period,
		})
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

/// An encrypted connection's keys and key refresh schedule, owned by the one direction that
/// sends or receives media. Only model checks copy it: a copy's generator draws the same
/// refresh keys as the original's, so two live copies must never both send.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) struct CipherSettings {
	pub(crate) direction: MediaDirection,
	pub(crate) key_refresh: KeyMaterialRefreshSettings,
	pub(crate) stream_keys: StreamEncryptionKeys,
	/// Draws the keys of later refreshes.
	pub(crate) rng: Rng,
}

impl CipherSettings {
	/// New random keys, for the side that sends them first.
	pub(crate) fn new_random(encryption: &Encryption, km_refresh: &KeyMaterialRefreshSettings, rng: &mut Rng) -> Self {
		Self {
			direction: encryption.direction,
			key_refresh: km_refresh.clone(),
			stream_keys: StreamEncryptionKeys::new_random(&encryption.passphrase, encryption.key_size, rng),
			rng: rng.fork(),
		}
	}

	/// The caller's keys, subject to the listener's minimum key length.
	pub(crate) fn new(
		settings: &Encryption,
		km_refresh: &KeyMaterialRefreshSettings,
		key_material: &KeyingMaterialMessage,
		rng: &mut Rng,
	) -> Result<Self, KeyMaterialError> {
		Ok(Self {
			direction: settings.direction,
			stream_keys: StreamEncryptionKeys::unwrap_from(&settings.passphrase, settings.key_size, key_material)?,
			key_refresh: km_refresh.clone(),
			rng: rng.fork(),
		})
	}

	pub(crate) fn wrap_keying_material(&self) -> Option<KeyingMaterialMessage> {
		self.stream_keys.wrap()
	}

	/// The peer's copy of these keys, as it unwraps them from the key material.
	#[cfg(test)]
	pub(crate) fn peer(&self, encryption: &Encryption) -> Self {
		Self {
			direction: match encryption.direction {
				MediaDirection::Send => MediaDirection::Receive,
				MediaDirection::Receive => MediaDirection::Send,
			},
			key_refresh: self.key_refresh.clone(),
			stream_keys: self.stream_keys.peer(&encryption.passphrase),
			rng: crate::rng::test_rng(),
		}
	}
}
