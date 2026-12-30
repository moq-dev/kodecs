use super::*;
use crate::options::{self, KeySize, Passphrase};

fn encryption() -> options::Encryption {
	options::Encryption {
		direction: MediaDirection::Send,
		key_size: KeySize::AES192,
		passphrase: Passphrase::try_from("1234567890".to_string()).unwrap(),
	}
}

fn new_settings() -> CipherSettings {
	CipherSettings::new_random(&encryption(), &Default::default(), &mut crate::rng::test_rng())
}

fn data_packet(encryption: DataEncryption, payload: &str) -> DataPacket {
	DataPacket {
		seq_number: SeqNumber::new_truncate(3),
		message_loc: PacketLocation::ONLY,
		in_order_delivery: false,
		encryption,
		retransmitted: false,
		message_number: MsgNumber(1),
		timestamp: TimeStamp::MIN,
		dest_sockid: SocketId(0),
		payload: bytes::Bytes::copy_from_slice(payload.as_bytes()),
	}
}

fn decrypt(decryption: &Decryption, packet: &DataPacket) -> Result<DataPacket, DecryptionError> {
	let mut packet = packet.clone();
	let mut decryption = decryption.clone();
	decryption.decrypt(&mut packet)?;
	Ok(packet)
}

#[test]
fn round_trip() {
	let settings = new_settings();
	let original_packet = data_packet(DataEncryption::None, "test round_trip");

	let mut decryption = Decryption::new(Some(settings.peer(&encryption())));
	let mut encryption = Encryption::new(Some(settings));
	let mut encrypted_packet = original_packet.clone();
	let key_material = encryption
		.prepare(&mut encrypted_packet, 0, DataEncryption::None)
		.unwrap();
	let encrypted_packet = encryption.wire_packet(&encrypted_packet);
	assert_ne!(encrypted_packet.payload, original_packet.payload);
	assert_eq!(key_material, None);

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
	sender.prepare(&mut first, 0, DataEncryption::None).unwrap();
	let mut last = packet.clone();
	last.seq_number = packet.seq_number - 1;
	sender
		.prepare(&mut last, u64::from(SeqNumber::MAX) - 1, DataEncryption::Even)
		.unwrap();
	let mut repeated = packet.clone();
	assert_eq!(
		sender.prepare(&mut repeated, u64::from(SeqNumber::MAX), DataEncryption::Even),
		Err(KeyExpired)
	);
	assert_eq!(repeated, packet);
}

#[test]
fn shared_plaintext_and_datagrams_survive_retransmission() {
	let settings = new_settings();
	let mut receiver = Decryption::new(Some(settings.peer(&encryption())));
	let mut sender = Encryption::new(Some(settings));
	let mut packet = data_packet(DataEncryption::None, "shared payload");
	let shared = packet.payload.clone();
	sender.prepare(&mut packet, 0, DataEncryption::None).unwrap();
	let mut batch = vec![7; 16];
	sender.serialize(&packet, &mut batch);
	let mut wire = sender.wire_packet(&packet);
	let encrypted = wire.payload.clone();
	assert_eq!(&batch[..16], &[7; 16]);
	assert_eq!(&batch[32..], &encrypted[..]);
	assert_eq!(packet.payload.as_ptr(), shared.as_ptr());
	assert_ne!(encrypted, shared);
	receiver.decrypt(&mut wire).unwrap();
	assert_eq!(wire.payload, shared);
	packet.retransmitted = true;
	let mut retry = sender.wire_packet(&packet);
	assert_eq!(retry.payload, encrypted);
	receiver.decrypt(&mut retry).unwrap();
	assert_eq!(retry.payload, shared);
	assert_eq!(wire.payload.as_ptr().wrapping_add(shared.len()), retry.payload.as_ptr());
}

#[test]
fn receive_slabs_recycle_only_unshared_storage() {
	let mut slabs = ReceiveSlabs::default();
	let batch = u16::MAX as usize;
	let mut retained = slabs.take(batch);
	retained.fill(42);
	let retained = retained.freeze();
	let recycled = slabs.take(batch).as_ptr();
	drop(slabs.take(batch));
	let next = slabs.take(batch);
	assert_ne!(next.as_ptr(), retained.as_ptr());
	assert!(retained.iter().all(|&b| b == 42));
	assert_eq!(slabs.take(batch).as_ptr(), recycled);
}
