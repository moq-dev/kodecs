//! The even and odd stream encryption keys, wrapped into and out of key material.

use std::fmt::Debug;

use zeroize::Zeroizing;

use crate::{
	options::{KeySize, Passphrase},
	packet::*,
	rng::Rng,
};

use super::key::*;

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum KeyMaterialError {
	/// The connection is not encrypted.
	NoKeys,
	/// A cipher other than AES-CTR, the one this crate implements.
	UnsupportedCipher(CipherType),
	/// The salt or a key has the wrong length.
	Malformed,
	/// The keys fail the wrap's integrity check: a different passphrase.
	BadSecret,
	/// A key refresh with a different salt or key size, which would need the passphrase key
	/// derived again. libsrt keeps both for the connection's life.
	Rekeyed,
	/// A key refresh response that does not echo the request.
	InvalidRefreshResponse(KeyingMaterialMessage),
}

/// The stream keys, and the passphrase key that wraps them, derived once per connection.
///
/// Owned by the one direction that uses them: neither the keys nor their expanded ciphers are
/// ever copied.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct StreamEncryptionKeys {
	salt: Salt,
	kek: KeyEncryptionKey,
	even_key: Option<StreamKey>,
	odd_key: Option<StreamKey>,
	/// The slot the last accepted refresh, or the first key material, filled. The peer sends
	/// with that key until it announces the next one, so every later refresh carries it
	/// unchanged and replaces only the other slot.
	current: DataEncryption,
}

impl StreamEncryptionKeys {
	pub(crate) fn new_random(passphrase: &Passphrase, key_size: KeySize, rng: &mut Rng) -> Self {
		let salt = Salt::new_random(rng);
		Self {
			kek: KeyEncryptionKey::new(passphrase, key_size, &salt),
			salt,
			even_key: Some(StreamKey::new(EncryptionKey::new_random(key_size, rng))),
			odd_key: Some(StreamKey::new(EncryptionKey::new_random(key_size, rng))),
			current: DataEncryption::Even,
		}
	}

	pub(super) fn initial_key(&self) -> DataEncryption {
		if self.even_key.is_some() {
			DataEncryption::Even
		} else {
			DataEncryption::Odd
		}
	}

	/// The size of the keys.
	pub(crate) fn key_size(&self) -> KeySize {
		self.even_key
			.as_ref()
			.or(self.odd_key.as_ref())
			.map_or(KeySize::Unspecified, |key| key.key().size())
	}

	/// Replaces the key `active_sek` isn't using with a new one, returning the key material
	/// that announces it.
	pub(crate) fn commission_next_key(
		&mut self,
		active_sek: DataEncryption,
		rng: &mut Rng,
	) -> Option<KeyingMaterialMessage> {
		use DataEncryption::*;
		let key = StreamKey::new(EncryptionKey::new_random(self.key_size(), rng));
		match active_sek {
			Even => self.odd_key = Some(key),
			Odd => self.even_key = Some(key),
			None => return Option::None,
		}
		self.wrap()
	}

	/// Unwraps the keys in `key_material`, at whatever size they have.
	pub(crate) fn unwrap_from(
		passphrase: &Passphrase,
		key_material: &KeyingMaterialMessage,
	) -> Result<Self, KeyMaterialError> {
		let (salt, key_size) = Self::check(key_material)?;
		let kek = KeyEncryptionKey::new(passphrase, key_size, &salt);
		let (even_key, odd_key) = Self::unwrap_keys(&kek, key_material)?;
		let current = if even_key.is_some() {
			DataEncryption::Even
		} else {
			DataEncryption::Odd
		};
		Ok(StreamEncryptionKeys {
			salt,
			kek,
			even_key: even_key.map(StreamKey::new),
			odd_key: odd_key.map(StreamKey::new),
			current,
		})
	}

	/// Takes the keys a key refresh carries, under the passphrase key the connection already
	/// has, so a refresh costs an unwrap rather than a key derivation.
	///
	/// Only the refresh after the last one changes anything: it carries the key in use
	/// unchanged and a new key for the other slot. Any other authentic key material, such as a
	/// late copy of an older refresh, changes nothing but is still `Ok`, so the peer, which
	/// retries until answered, hears back.
	pub(crate) fn refresh(&mut self, key_material: &KeyingMaterialMessage) -> Result<(), KeyMaterialError> {
		use DataEncryption::*;
		let (salt, key_size) = Self::check(key_material)?;
		if salt != self.salt || key_size != self.key_size() {
			return Err(KeyMaterialError::Rekeyed);
		}
		let (even, odd) = Self::unwrap_keys(&self.kek, key_material)?;
		let (kept, next, next_slot) = match self.current {
			Even => (even, odd, Odd),
			Odd => (odd, even, Even),
			None => unreachable!("a key is installed"),
		};
		let (Some(kept), Some(next)) = (kept, next) else {
			return Ok(());
		};
		if self.get_key(self.current).map(StreamKey::key) != Some(&kept)
			|| self.get_key(next_slot).map(StreamKey::key) == Some(&next)
		{
			return Ok(());
		}
		let slot = match next_slot {
			Even => &mut self.even_key,
			_ => &mut self.odd_key,
		};
		*slot = Some(StreamKey::new(next));
		self.current = next_slot;
		Ok(())
	}

	/// The salt and key size of key material that agrees with itself.
	fn check(key_material: &KeyingMaterialMessage) -> Result<(Salt, KeySize), KeyMaterialError> {
		use KeyMaterialError::*;

		if key_material.cipher != CipherType::Ctr {
			return Err(UnsupportedCipher(key_material.cipher));
		}

		let salt = Salt::try_from(&key_material.salt).ok_or(Malformed)?;
		let key_len = key_material.key_len();
		let key_size = u16::try_from(key_len)
			.ok()
			.and_then(|len| KeySize::try_from(len).ok())
			.ok_or(Malformed)?;
		if !(KeyFlags::EVEN | KeyFlags::ODD).contains(key_material.key_flags) {
			return Err(Malformed);
		}
		let count = key_material.key_flags.bits().count_ones() as usize;
		if key_size == KeySize::Unspecified || count == 0 || key_material.wrapped_keys.len() != key_len * count + 8 {
			return Err(Malformed);
		}
		Ok((salt, key_size))
	}

	#[allow(clippy::type_complexity, reason = "the even and odd keys")]
	fn unwrap_keys(
		kek: &KeyEncryptionKey,
		key_material: &KeyingMaterialMessage,
	) -> Result<(Option<EncryptionKey>, Option<EncryptionKey>), KeyMaterialError> {
		use KeyMaterialError::*;
		let key_len = key_material.key_len();
		let keys = kek.unwrap(&key_material.wrapped_keys).ok_or(BadSecret)?;

		// The even key comes first when both are present.
		let mut keys = keys.chunks_exact(key_len).map(EncryptionKey::try_from);
		let even_key = match key_material.key_flags.contains(KeyFlags::EVEN) {
			true => Some(keys.next().flatten().ok_or(Malformed)?),
			false => None,
		};
		let odd_key = match key_material.key_flags.contains(KeyFlags::ODD) {
			true => Some(keys.next().flatten().ok_or(Malformed)?),
			false => None,
		};

		Ok((even_key, odd_key))
	}

	/// Wraps the keys under the passphrase key, or `None` without any.
	pub(crate) fn wrap(&self) -> Option<KeyingMaterialMessage> {
		let key_flags = match (&self.even_key, &self.odd_key) {
			(Some(_), Some(_)) => KeyFlags::EVEN | KeyFlags::ODD,
			(Some(_), None) => KeyFlags::EVEN,
			(None, Some(_)) => KeyFlags::ODD,
			(None, None) => return None,
		};

		let mut keys = Zeroizing::new(Vec::new());
		for key in [&self.even_key, &self.odd_key].into_iter().flatten() {
			keys.extend(key.key().as_bytes());
		}

		Some(KeyingMaterialMessage {
			pt: PacketType::KeyingMaterial,
			key_flags,
			keki: 0,
			cipher: CipherType::Ctr,
			auth: Auth::None,
			salt: self.salt.as_slice().to_vec(),
			wrapped_keys: self.kek.wrap(&keys)?,
		})
	}

	/// Encrypts or decrypts `data` in place with the selected key, returning its length, or
	/// `None` without that key.
	pub(crate) fn apply(&self, sek_selection: DataEncryption, seq_number: SeqNumber, data: &mut [u8]) -> Option<usize> {
		let sek = self.get_key(sek_selection)?;
		sek.apply(&self.salt.generate_stream_iv_for(seq_number), data);
		Some(data.len())
	}

	/// Whether `sek_selection` names a key this side has.
	pub(crate) fn has_key(&self, sek_selection: DataEncryption) -> bool {
		self.get_key(sek_selection).is_some()
	}

	fn get_key(&self, active: DataEncryption) -> Option<&StreamKey> {
		use crate::packet::DataEncryption::*;
		match active {
			Even => self.even_key.as_ref(),
			Odd => self.odd_key.as_ref(),
			None => Option::None,
		}
	}

	/// The copy of these keys the peer unwraps from their key material.
	#[cfg(test)]
	pub(crate) fn peer(&self, passphrase: &Passphrase) -> Self {
		Self::unwrap_from(passphrase, &self.wrap().unwrap()).unwrap()
	}
}

#[cfg(test)]
mod test;
