//! HaiCrypt, SRT's AES-CTR payload encryption, and the key refreshes that rotate its keys.

pub(crate) mod key;
pub(crate) mod stream;

use std::fmt::{self, Debug};

use bytes::{Bytes, BytesMut};

use crate::{packet::*, settings::*};

use stream::KeyMaterialError;
#[cfg(test)]
use stream::StreamEncryptionKeys;

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum DecryptionError {
	/// A plaintext packet on an encrypted connection.
	UnexpectedUnencryptedPacket,
	/// An encrypted packet on a plaintext connection.
	UnexpectedEncryptedPacket,
	/// An encrypted packet under a key the peer never sent.
	DecryptionFailure,
}

/// A UDP batch at a time. Two retired batches cover the benchmark's 50 packets in
/// playout at 1,316 bytes each. Only reclaim when all slices have been released, even
/// those held by the application. Otherwise retire our handle and let the last reader free it.
#[derive(Clone, Debug, Default, Eq, PartialEq, Hash)]
struct ReceiveSlabs {
	active: BytesMut,
	previous: [BytesMut; 2],
}

impl ReceiveSlabs {
	fn take(&mut self, size: usize) -> BytesMut {
		const BATCH: usize = u16::MAX as usize;
		if self.active.capacity() < size {
			self.previous.rotate_left(1);
			std::mem::swap(&mut self.active, &mut self.previous[1]);
			if !self.active.try_reclaim(BATCH) {
				self.active = BytesMut::with_capacity(BATCH);
			}
		}
		self.active.resize(size, 0);
		self.active.split()
	}
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) struct Decryption {
	cipher: Option<CipherSettings>,
	slabs: ReceiveSlabs,
}

impl Decryption {
	pub(crate) fn new(cipher: Option<CipherSettings>) -> Self {
		Self {
			cipher,
			slabs: ReceiveSlabs::default(),
		}
	}

	/// Decrypts directly from the datagram into a slice of the receive pool.
	pub(crate) fn decrypt(&mut self, packet: &mut DataPacket) -> Result<usize, DecryptionError> {
		use DecryptionError::*;
		match (packet.encryption, &self.cipher) {
			(DataEncryption::None, None) => Ok(0),
			(DataEncryption::None, Some(_)) => Err(UnexpectedUnencryptedPacket),
			(DataEncryption::Even | DataEncryption::Odd, None) => Err(UnexpectedEncryptedPacket),
			(selected_sek, Some(cipher)) => {
				if !cipher.stream_keys.has_key(selected_sek) {
					return Err(DecryptionFailure);
				}
				let bytes = packet.payload.len();
				let mut output = self.slabs.take(bytes);
				cipher
					.stream_keys
					.apply(selected_sek, packet.seq_number, &packet.payload, &mut output)
					.ok_or(DecryptionFailure)?;
				packet.payload = output.freeze();
				packet.encryption = DataEncryption::None;
				Ok(bytes)
			}
		}
	}

	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn stream_keys(&self) -> Option<&StreamEncryptionKeys> {
		self.cipher.as_ref().map(|cipher| &cipher.stream_keys)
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

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) struct Encryption(Option<EncryptionState>);

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct EncryptionState {
	cipher: CipherSettings,
	active_sek: DataEncryption,
	first_ordinal: Option<u64>,
	sent: usize,
	rotation: Rotation,
	until_retry: usize,
}

#[derive(Clone, Eq, PartialEq, Hash)]
enum Rotation {
	Idle,
	Announced(KeyingMaterialMessage),
	Acknowledged,
}

impl Debug for Rotation {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(match self {
			Self::Idle => "Idle",
			Self::Announced(_) => "Announced",
			Self::Acknowledged => "Acknowledged",
		})
	}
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

	/// Select a key on first send. The ordinal includes sequences skipped before transmission.
	pub(crate) fn prepare(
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
				.commission_next_key(state.active_sek, &mut state.cipher.rng)
				.expect("active key is installed");
			state.rotation = Rotation::Announced(km);
			state.until_retry = 0;
		}
		packet.encryption = state.active_sek;
		state.sent += 1;

		let refresh = &state.cipher.key_refresh;
		if let Rotation::Announced(km) = &state.rotation {
			if state.until_retry == 0 {
				state.until_retry = refresh.pre_announcement_period().min(1_000);
				return Ok(Some(km.clone()));
			}
			state.until_retry -= 1;
		}
		Ok(None)
	}

	/// Each retained packet pins its key slot until it leaves the send window. Reuse
	/// that slot and sequence number for repairs, reading the same immutable plaintext.
	pub(crate) fn serialize(&self, packet: &DataPacket, buf: &mut Vec<u8>) {
		let Some(state) = &self.0 else {
			packet.serialize(buf);
			return;
		};
		buf.reserve(Packet::SRT_HEADER_SIZE + packet.payload.len());
		// Let the wire codec write just the header, without cloning the shared payload.
		DataPacket {
			payload: Bytes::new(),
			..*packet
		}
		.serialize(buf);
		let start = buf.len();
		buf.resize(start + packet.payload.len(), 0);
		state
			.cipher
			.stream_keys
			.apply(packet.encryption, packet.seq_number, &packet.payload, &mut buf[start..])
			.expect("retained key is installed");
	}

	#[cfg(test)]
	pub(crate) fn wire_packet(&self, packet: &DataPacket) -> DataPacket {
		let mut buf = Vec::new();
		self.serialize(packet, &mut buf);
		DataPacket::parse(&mut Bytes::from(buf)).unwrap()
	}

	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn stream_keys(&self) -> Option<&StreamEncryptionKeys> {
		self.0.as_ref().map(|state| &state.cipher.stream_keys)
	}

	/// Stops announcing key material once the peer echoes it back.
	pub(crate) fn handle_key_refresh_response(&mut self, km: KeyingMaterialMessage) -> Result<(), KeyMaterialError> {
		let state = self.0.as_mut().ok_or(KeyMaterialError::NoKeys)?;
		if matches!(&state.rotation, Rotation::Announced(expected) if *expected == km) {
			state.rotation = Rotation::Acknowledged;
			Ok(())
		} else {
			Err(KeyMaterialError::InvalidRefreshResponse)
		}
	}
}

#[cfg(test)]
mod model;
#[cfg(test)]
mod test;
