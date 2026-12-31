//! The `srt_key_refresh` fuzz target, here to reach the keys it checks.

use std::sync::OnceLock;

use super::*;

/// The salt every input's keys are wrapped under.
const SALT: [u8; 16] = *b"a fuzzer's salt.";
/// The keys a receiver starts with, by the byte they repeat.
const START: [u8; 2] = [0, 1];

/// The receiver of a peer that knows the passphrase, for each key size. Deriving the passphrase key
/// takes about a millisecond, so every input shares one.
fn receiver(size: usize) -> StreamEncryptionKeys {
	static RECEIVERS: [OnceLock<StreamEncryptionKeys>; 3] = [const { OnceLock::new() }; 3];
	let start = || {
		let passphrase = Passphrase::try_from("a passphrase".to_string()).expect("a valid passphrase");
		let salt = Salt::try_from(&SALT).expect("16 bytes");
		let kek = KeyEncryptionKey::new(
			&passphrase,
			[KeySize::AES128, KeySize::AES192, KeySize::AES256][size],
			&salt,
		);
		let message = announce(&kek, EVEN | ODD, START, key_bytes(size));
		StreamEncryptionKeys::unwrap_from(&passphrase, KeySize::Unspecified, &message).expect("genuine keys")
	};
	RECEIVERS[size].get_or_init(start).clone()
}

fn key_bytes(size: usize) -> usize {
	16 + 8 * size
}

/// A peer's announcement of the keys `flags` name, each `length` copies of its byte in `keys`.
fn announce(kek: &KeyEncryptionKey, flags: u8, keys: [u8; 2], length: usize) -> KeyingMaterialMessage {
	let mut plain = Vec::new();
	for (flag, key) in [EVEN, ODD].into_iter().zip(keys) {
		if flags & flag != 0 {
			plain.extend(vec![key; length]);
		}
	}
	KeyingMaterialMessage {
		pt: KEYING_MATERIAL,
		key_flags: flags,
		keki: 0,
		cipher: CTR,
		salt: SALT.to_vec(),
		// Without keys there is nothing to wrap, only the wrap's own eight bytes to check.
		wrapped_keys: if plain.is_empty() {
			vec![0; 8]
		} else {
			kek.wrap(&plain).expect("whole blocks wrap")
		},
	}
}

/// What a receiver should hold: the keys themselves, where it keeps only digests of those replaced.
struct Model {
	/// The even key, then the odd one.
	slots: [Vec<u8>; 2],
	/// Every key ever replaced, newest last.
	replaced: Vec<Vec<u8>>,
}

impl Model {
	fn refresh(&mut self, flags: u8, plain: &[u8], length: usize) {
		let mut keys = plain.chunks(length);
		let new = [EVEN, ODD].map(|flag| (flags & flag != 0).then(|| keys.next().expect("a key for each flag")));
		let remembered = &self.replaced[self.replaced.len().saturating_sub(RETIRED_KEYS)..];
		if new.iter().flatten().any(|key| remembered.iter().any(|old| old == key)) {
			return;
		}
		for (slot, key) in self.slots.iter_mut().zip(new) {
			if let Some(key) = key
				&& slot != key
			{
				self.replaced.push(std::mem::replace(slot, key.to_vec()));
			}
		}
	}

	fn check(&self, keys: &StreamEncryptionKeys) {
		let held = [&keys.even_key, &keys.odd_key].map(|key| key.as_ref().expect("a slot emptied").key().as_bytes());
		assert_eq!(held, [&self.slots[0][..], &self.slots[1][..]], "holds other keys");
		assert!(keys.retired.len() <= RETIRED_KEYS, "remembers too many keys");
	}
}

/// Refreshes one receiver with a peer's announcements. See [`crate::fuzz::key_refresh`].
pub(crate) fn refresh(data: &[u8]) -> bool {
	let Some((&size, mut input)) = data.split_first() else {
		return false;
	};
	let size = usize::from(size) % 3;
	let length = key_bytes(size);
	let mut keys = receiver(size);
	let mut model = Model {
		slots: START.map(|key| vec![key; length]),
		replaced: Vec::new(),
	};
	let mut refreshed = false;
	while let [control, a, b, rest @ ..] = input {
		input = rest;
		let flags = control & (EVEN | ODD);
		let position = usize::from(*a);
		let mut message = announce(&keys.kek, flags, [*a, *b], length);
		// What a peer without the passphrase, or one that breaks the rules, gets instead.
		let mut refused = (flags == 0).then_some(KeyMaterialError::Malformed);
		match control >> 2 & 7 {
			4 => {
				let position = position % message.wrapped_keys.len();
				message.wrapped_keys[position] ^= b | 1;
				refused = refused.or(Some(KeyMaterialError::BadSecret));
			}
			5 => {
				message.salt[position % SALT.len()] ^= b | 1;
				refused = refused.or(Some(KeyMaterialError::Rekeyed));
			}
			6 => {
				message = announce(&keys.kek, flags, [*a, *b], key_bytes((size + 1) % 3));
				refused = refused.or(Some(KeyMaterialError::Rekeyed));
			}
			7 => {
				let (bytes, rest) = input.split_at(position.min(input.len()));
				input = rest;
				let Some(parsed) = parse(bytes) else { continue };
				message = parsed;
				refused = None;
				if keys.clone().refresh(&message).is_err() {
					let before = keys.clone();
					assert!(keys.refresh(&message).is_err(), "changed its mind");
					assert_eq!(keys, before, "a refused refresh changed the keys");
					continue;
				}
			}
			_ => {}
		}
		if let Some(refused) = refused {
			let before = keys.clone();
			assert_eq!(keys.refresh(&message), Err(refused));
			assert_eq!(keys, before, "a refused refresh changed the keys");
			continue;
		}
		assert_eq!(keys.refresh(&message), Ok(()));
		let plain = keys
			.kek
			.unwrap(&message.wrapped_keys)
			.expect("took keys that do not unwrap");
		model.refresh(message.key_flags, &plain, length);
		model.check(&keys);
		refreshed = true;
	}
	refreshed
}

/// The key material `bytes` carry on the wire, in a key refresh request.
fn parse(bytes: &[u8]) -> Option<KeyingMaterialMessage> {
	let mut datagram = vec![0xff, 0xff, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
	datagram.extend_from_slice(bytes);
	let Ok(Packet::Control(control)) = Packet::parse(&mut &datagram[..], false) else {
		return None;
	};
	match control.control_type {
		ControlTypes::Srt(SrtControlPacket::KeyRefreshRequest(message)) => Some(message),
		_ => None,
	}
}

/// Inputs for each key size: rotations announced ahead and then alone, an old key coming back, every
/// kind of refusal, and the same material as it arrives on the wire.
pub(crate) fn seeds() -> Vec<Vec<u8>> {
	(0..3)
		.map(|size| {
			let mut data = vec![size];
			// More rotations than a receiver remembers, replaying the first key at the end.
			for key in 2..24 {
				data.extend([EVEN | ODD, key & !1, (key - 1) | 1]);
				data.extend([EVEN << (key % 2), key, key]);
			}
			data.extend([EVEN, 20, 0, EVEN, 0, 0]);
			for refusal in [0, 4 << 2, 5 << 2, 6 << 2] {
				data.extend([refusal | ODD, 3, 40, refusal, 0, 0]);
			}
			let size = usize::from(size);
			let request = announce(&receiver(size).kek, EVEN | ODD, [50, 51], key_bytes(size));
			let mut datagram = Vec::new();
			Packet::from(ControlPacket {
				timestamp: TimeStamp::from_micros(0),
				dest_sockid: SocketId(0),
				control_type: ControlTypes::Srt(SrtControlPacket::KeyRefreshRequest(request)),
			})
			.serialize(&mut datagram);
			let body = &datagram[Packet::SRT_HEADER_SIZE..];
			data.extend([7 << 2, u8::try_from(body.len()).expect("a short message"), 0]);
			data.extend_from_slice(body);
			data
		})
		.collect()
}
