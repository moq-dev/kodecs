//! HaiCrypt, SRT's AES-CTR payload encryption, and the key refreshes that rotate its keys.

pub(crate) mod key;
pub(crate) mod stream;

use std::fmt::Debug;

use crate::{packet::*, settings::*};

use stream::KeyMaterialError;

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum DecryptionError {
	/// A plaintext packet on an encrypted connection.
	UnexpectedUnencryptedPacket,
	/// An encrypted packet on a plaintext connection.
	UnexpectedEncryptedPacket,
	/// An encrypted packet under a key the peer never sent.
	DecryptionFailure,
}

#[derive(Debug)]
pub(crate) struct Decryption {
	cipher: Option<CipherSettings>,
}

impl Decryption {
	pub(crate) fn new(cipher: Option<CipherSettings>) -> Self {
		Self { cipher }
	}

	/// Decrypts `packet` in place, returning the bytes it decrypted.
	pub(crate) fn decrypt(&self, packet: &mut DataPacket) -> Result<usize, DecryptionError> {
		use DecryptionError::*;
		match (packet.encryption, &self.cipher) {
			(DataEncryption::None, None) => Ok(0),
			(DataEncryption::None, Some(_)) => Err(UnexpectedUnencryptedPacket),
			(DataEncryption::Even | DataEncryption::Odd, None) => Err(UnexpectedEncryptedPacket),
			(selected_sek, Some(cipher)) => {
				let mut data = packet.payload.to_vec();
				let bytes = cipher
					.stream_keys
					.apply(selected_sek, packet.seq_number, &mut data)
					.ok_or(DecryptionFailure)?;
				packet.encryption = DataEncryption::None;
				packet.payload = data.into();
				Ok(bytes)
			}
		}
	}

	/// Takes the keys a peer's key refresh request carries, returning the response that
	/// acknowledges them.
	pub(crate) fn refresh_key_material(
		&mut self,
		keying_material: KeyingMaterialMessage,
	) -> Result<KeyingMaterialMessage, KeyMaterialError> {
		let cipher = self.cipher.as_mut().ok_or(KeyMaterialError::NoKeys)?;
		cipher.stream_keys.refresh(&keying_material)?;
		Ok(keying_material)
	}
}

#[derive(Debug)]
pub(crate) struct Encryption(Option<EncryptionState>);

#[derive(Debug)]
struct EncryptionState {
	cipher: CipherSettings,
	active_sek: DataEncryption,
	first_ordinal: Option<u64>,
	sent: usize,
	rotation: Rotation,
	until_retry: usize,
}

#[derive(Debug)]
enum Rotation {
	Idle,
	Announced(KeyingMaterialMessage),
	Acknowledged,
}

/// Sending would reuse an AES-CTR packet IV.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct KeyExpired;

impl Encryption {
	pub(crate) fn new(settings: Option<CipherSettings>) -> Self {
		Self(settings.map(|cipher| EncryptionState {
			active_sek: cipher.stream_keys.initial_key(),
			cipher,
			first_ordinal: None,
			sent: 0,
			rotation: Rotation::Idle,
			until_retry: 0,
		}))
	}

	/// Encrypts a packet on its first send. The ordinal includes sequences skipped before transmission.
	pub(crate) fn encrypt(
		&mut self,
		packet: &mut DataPacket,
		ordinal: u64,
		oldest: DataEncryption,
	) -> Result<Option<KeyingMaterialMessage>, KeyExpired> {
		let Some(state) = &mut self.0 else { return Ok(None) };
		let refresh = &state.cipher.key_refresh;
		if state.sent >= refresh.period() && matches!(state.rotation, Rotation::Acknowledged) {
			state.active_sek = match state.active_sek {
				DataEncryption::Even => DataEncryption::Odd,
				DataEncryption::Odd => DataEncryption::Even,
				DataEncryption::None => unreachable!("active key is installed"),
			};
			state.rotation = Rotation::Idle;
			state.first_ordinal = None;
			state.sent = 0;
		}
		if ordinal - *state.first_ordinal.get_or_insert(ordinal) >= u64::from(SeqNumber::MAX) {
			return Err(KeyExpired);
		}

		// Sent packets are contiguous in key order. If a previous generation is
		// still retransmittable it owns the oldest packet in the window.
		if state.sent >= refresh.period() - refresh.pre_announcement_period()
			&& matches!(state.rotation, Rotation::Idle)
			&& (oldest == DataEncryption::None || oldest == state.active_sek)
		{
			let km = state
				.cipher
				.stream_keys
				.commission_next_key(state.active_sek)
				.expect("active key is installed");
			state.rotation = Rotation::Announced(km);
			state.until_retry = 0;
		}
		let mut data = packet.payload.to_vec();
		state
			.cipher
			.stream_keys
			.apply(state.active_sek, packet.seq_number, &mut data)
			.expect("active key is installed");
		packet.payload = data.into();
		packet.encryption = state.active_sek;
		state.sent += 1;

		if let Rotation::Announced(km) = &state.rotation {
			if state.until_retry == 0 {
				state.until_retry = refresh.pre_announcement_period().min(1_000);
				return Ok(Some(km.clone()));
			}
			state.until_retry -= 1;
		}
		Ok(None)
	}

	/// Stops announcing key material once the peer echoes it back.
	pub(crate) fn handle_key_refresh_response(&mut self, km: KeyingMaterialMessage) -> Result<(), KeyMaterialError> {
		let state = self.0.as_mut().ok_or(KeyMaterialError::NoKeys)?;
		if matches!(&state.rotation, Rotation::Announced(expected) if *expected == km) {
			state.rotation = Rotation::Acknowledged;
			Ok(())
		} else {
			Err(KeyMaterialError::InvalidRefreshResponse(km))
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn key_settings() -> KeySettings {
		KeySettings {
			direction: MediaDirection::Send,
			key_size: KeySize::AES192,
			passphrase: Passphrase::try_from("1234567890".to_string()).unwrap(),
		}
	}

	fn new_settings() -> CipherSettings {
		CipherSettings::new_random(&key_settings(), &Default::default())
	}

	fn data_packet(encryption: DataEncryption, payload: &str) -> DataPacket {
		DataPacket {
			seq_number: SeqNumber::new_truncate(3),
			message_loc: PacketLocation::ONLY,
			in_order_delivery: false,
			encryption,
			retransmitted: false,
			message_number: MsgNumber::new_truncate(1),
			timestamp: TimeStamp::MIN,
			dest_sockid: SocketId(0),
			payload: bytes::Bytes::copy_from_slice(payload.as_bytes()),
		}
	}

	fn decrypt(decryption: &Decryption, packet: &DataPacket) -> Result<DataPacket, DecryptionError> {
		let mut packet = packet.clone();
		decryption.decrypt(&mut packet)?;
		Ok(packet)
	}

	#[test]
	fn round_trip() {
		let settings = new_settings();
		let original_packet = data_packet(DataEncryption::None, "test round_trip");

		let mut encryption = Encryption::new(Some(settings.clone()));
		let mut encrypted_packet = original_packet.clone();
		let key_material = encryption
			.encrypt(&mut encrypted_packet, 0, DataEncryption::None)
			.unwrap();
		assert_ne!(encrypted_packet, original_packet);
		assert_eq!(key_material, None);

		let decryption = Decryption::new(Some(settings));
		let mut decrypted_packet = encrypted_packet;
		assert_eq!(
			decryption.decrypt(&mut decrypted_packet),
			Ok(original_packet.payload.len())
		);
		assert_eq!(decrypted_packet, original_packet);
	}

	#[test]
	fn decryption_failure() {
		use DecryptionError::*;
		let with_keys = || Decryption::new(Some(new_settings()));
		let without_keys = || Decryption::new(None);
		let new_packet = |encryption| data_packet(encryption, "test decryption_failure");

		let packet = new_packet(DataEncryption::None);
		assert_eq!(decrypt(&with_keys(), &packet), Err(UnexpectedUnencryptedPacket));
		assert_eq!(decrypt(&without_keys(), &packet), Ok(packet));

		for sek in [DataEncryption::Even, DataEncryption::Odd] {
			let packet = new_packet(sek);
			assert_eq!(decrypt(&without_keys(), &packet), Err(UnexpectedEncryptedPacket));
		}
	}

	#[test]
	fn a_key_covers_less_than_one_sequence_space_including_unsent_packets() {
		let mut sender = Encryption::new(Some(new_settings()));
		let packet = data_packet(DataEncryption::None, "payload");
		let mut first = packet.clone();
		sender.encrypt(&mut first, 0, DataEncryption::None).unwrap();
		let mut last = packet.clone();
		last.seq_number = packet.seq_number - 1;
		sender
			.encrypt(&mut last, u64::from(SeqNumber::MAX) - 1, DataEncryption::Even)
			.unwrap();
		let mut repeated = packet.clone();
		assert_eq!(
			sender.encrypt(&mut repeated, u64::from(SeqNumber::MAX), DataEncryption::Even),
			Err(KeyExpired)
		);
		assert_eq!(repeated, packet);
	}
}
