//! Tests of Rattle's handshake, whose packets a second implementation of the generator predicts.

use crate::api::{Handshake, HandshakeError};
use crate::drive::{HANDSHAKE, opening, seed};
use proptest::prelude::*;

const PACKET: usize = 1536;

/// The generator as the Rust shell had it before Rattle, which fixed the packets of a seed.
struct Generator {
	state: [u64; 4],
}

impl Generator {
	fn from_seed(seed: [u8; 32]) -> Self {
		Self {
			state: std::array::from_fn(|index| {
				u64::from_le_bytes(seed[index * 8..][..8].try_into().unwrap())
					^ 0x9e37_79b9_7f4a_7c15_u64.wrapping_mul(index as u64 + 1)
			}),
		}
	}

	fn fill_bytes(&mut self, output: &mut [u8]) {
		for chunk in output.chunks_mut(8) {
			let mut x = self.state[0] ^ self.state[1].rotate_left(17);
			x ^= x << 13;
			x ^= x >> 7;
			x ^= x << 17;
			self.state.rotate_left(1);
			self.state[3] ^= x;
			chunk.copy_from_slice(&x.to_le_bytes()[..chunk.len()]);
		}
	}
}

/// Packets 0 and 1 of the handshake that `seed` begins.
fn packets(seed: [u8; 32]) -> Vec<u8> {
	let mut out = Vec::new();
	Handshake::seeded(seed).start(&mut out).unwrap();
	out
}

proptest! {
	#[test]
	fn seeds_make_the_packets_of_the_reference_generator(seed: [u8; 32]) {
		let mut expected = vec![3, 0, 0, 0, 0, 0, 0, 0, 0];
		expected.resize(1 + PACKET, 0);
		Generator::from_seed(seed).fill_bytes(&mut expected[9..]);
		prop_assert_eq!(packets(seed), expected);
	}
}

/// Every lane reaches the first word that depends on it, a lane that starts at zero included.
#[test]
fn lanes_mix_and_a_zero_lane_recovers() {
	let mut changed = [0; 32];
	changed[8] = 1;
	assert_ne!(packets([0; 32])[9..17], packets(changed)[9..17]);
	let mut zero = [0; 32];
	zero[..8].copy_from_slice(&0x9e37_79b9_7f4a_7c15_u64.to_le_bytes());
	assert_ne!(packets(zero)[9..17], [0; 8]);
}

#[test]
fn seeded_peers_complete_and_echo_packet_1() {
	let mut client = Handshake::seeded(seed(1));
	let mut server = Handshake::seeded(seed(2));
	let (mut to_server, mut to_client) = (Vec::new(), Vec::new());
	client.start(&mut to_server).unwrap();
	assert_eq!(to_server, opening(1));
	assert!(!server.process(&to_server, &mut to_client).unwrap());
	assert_eq!(to_client, [&opening(2)[..], &to_server[1..]].concat());
	to_server.clear();
	assert!(client.process(&to_client, &mut to_server).unwrap());
	assert_eq!(to_server, to_client[1..=PACKET]);
	assert!(client.remaining().is_empty());
	assert!(server.process(&to_server, &mut Vec::new()).unwrap());
}

/// However the peer's bytes split, the handshake ends with its last one and gives back the rest.
#[test]
fn split_input_completes_once_and_leaves_the_tail() {
	let tail = b"after handshake";
	let input = [&opening(1)[..], &[0; PACKET], tail].concat();
	for size in [1, 17, input.len()] {
		let mut server = Handshake::seeded(seed(2));
		let mut out = Vec::new();
		let mut after = Vec::new();
		let mut done = false;
		for (index, chunk) in input.chunks(size).enumerate() {
			if done {
				after.extend_from_slice(chunk);
				continue;
			}
			done = server.process(chunk, &mut out).unwrap();
			assert_eq!(done, (index + 1) * size >= HANDSHAKE);
			if done {
				after.extend_from_slice(server.remaining());
			}
		}
		assert_eq!(after, tail);
		assert_eq!(out.len(), HANDSHAKE);
	}
}

#[test]
fn a_foreign_version_or_more_input_after_the_end_fails() {
	let mut server = Handshake::seeded(seed(1));
	assert!(matches!(
		server.process(&[4], &mut Vec::new()),
		Err(HandshakeError::BadVersion)
	));
	assert!(matches!(
		server.process(&[3], &mut Vec::new()),
		Err(HandshakeError::Finished)
	));
}
