//! The `rtmp_handshake` target: either side of the handshake against hostile bytes or a real peer.

use super::{CAPTURES, Seed, Splits, reads};
use crate::api::{Handshake, HandshakeError};
use crate::drive::opening;

/// A packet 1 or 2.
const PACKET_LENGTH: usize = 1536;
/// The bytes each side sends: its version byte, packet 1, and packet 2.
const HANDSHAKE_LENGTH: usize = 1 + 2 * PACKET_LENGTH;
const VERSION: u8 = 3;

#[derive(Clone, Copy, Debug)]
enum Role {
	Server,
	Client,
}

/// Feed one read and return the response, and whether the handshake completed. An unfinished one
/// holds less than a packet.
fn feed(handshake: &mut Handshake, read: &[u8]) -> Result<(Vec<u8>, bool), HandshakeError> {
	let mut response = Vec::new();
	let done = handshake.process(read, &mut response)?;
	assert!(done || handshake.remaining().len() < PACKET_LENGTH);
	Ok((response, done))
}

/// Either side of the handshake, fed a hostile peer's bytes or a real peer's.
///
/// The first byte's low bit picks the side under test, a server or a client. Its next bit picks
/// the peer: clear feeds the rest of the input as the peer's bytes, and set runs a real peer of
/// the other type, seeded by the byte's remaining bits, that sends the rest of the input once its
/// handshake completes. The second byte seeds how each side's bytes split into reads, with 0
/// keeping each send whole. Returns whether the side under test completed.
pub fn rtmp_handshake(data: &[u8]) -> bool {
	let [mode, split, input @ ..] = data else {
		return false;
	};
	let peer_type = match mode & 1 {
		0 => Role::Server,
		_ => Role::Client,
	};
	match mode & 2 {
		0 => hostile(peer_type, *split, input),
		_ => with_peer(peer_type, u64::from(mode >> 2), *split, input),
	}
}

/// Feed `input` as the peer's bytes.
fn hostile(peer_type: Role, split: u8, input: &[u8]) -> bool {
	let (mut checked, _) = Checked::new(peer_type);
	for read in reads(split, input) {
		match checked.feed(read) {
			Ok((next, _)) => checked = next,
			Err(_) => return false,
		}
	}
	let completed = checked.stage.is_none();
	if completed {
		assert_eq!(
			checked.after,
			input[HANDSHAKE_LENGTH..],
			"the bytes after the handshake changed"
		);
	}
	completed
}

/// Run a real peer, seeded by `seed`, that sends `tail` after its handshake, and check that both
/// sides complete and the side under test hands back exactly `tail`.
fn with_peer(peer_type: Role, seed: u64, split: u8, tail: &[u8]) -> bool {
	let (mut checked, mut to_peer) = Checked::new(peer_type);
	let (peer, mut to_checked) = start(
		match peer_type {
			Role::Server => Role::Client,
			Role::Client => Role::Server,
		},
		seed,
	);
	let mut peer = Some(peer);
	let mut splits = Splits::new(split);

	while !to_checked.is_empty() || !to_peer.is_empty() {
		if !to_checked.is_empty() {
			let read: Vec<u8> = to_checked.drain(..splits.length(to_checked.len())).collect();
			let (next, response) = checked.feed(&read).expect("refused a real peer's handshake");
			checked = next;
			to_peer.extend(response);
		}
		if !to_peer.is_empty() {
			let read: Vec<u8> = to_peer.drain(..splits.length(to_peer.len())).collect();
			let mut stage = peer.take().expect("sent bytes after the handshake");
			let (response, done) = feed(&mut stage, &read).expect("the peer refused our handshake");
			to_checked.extend(response);
			if done {
				assert!(stage.remaining().is_empty(), "sent bytes after the handshake");
				to_checked.extend_from_slice(tail);
			} else {
				peer = Some(stage);
			}
		}
	}
	assert!(peer.is_none(), "the peer never completed");
	assert!(checked.stage.is_none(), "never completed with a real peer");
	assert_eq!(checked.after, tail, "the bytes after the handshake changed");
	true
}

/// A seeded handshake of `peer_type` and the bytes it sends first: a client opens with packets
/// 0 and 1, and a server answers the client's.
fn start(peer_type: Role, seed: u64) -> (Handshake, Vec<u8>) {
	let mut handshake = Handshake::seeded(crate::drive::seed(seed));
	let mut bytes = Vec::new();
	if let Role::Client = peer_type {
		handshake.start(&mut bytes).unwrap();
	}
	(handshake, bytes)
}

/// The side under test, checked after every read against everything its peer sent so far.
struct Checked {
	/// The handshake, or `None` once it completed.
	stage: Option<Handshake>,
	/// The peer's bytes through the read that completed the handshake.
	received: Vec<u8>,
	/// How many bytes this side has sent.
	sent: usize,
	/// The bytes the handshake handed back after itself, and every read since.
	after: Vec<u8>,
}

impl Checked {
	/// The side under test, with the bytes it sends first.
	fn new(peer_type: Role) -> (Self, Vec<u8>) {
		let (stage, bytes) = start(peer_type, 0);
		let checked = Self {
			stage: Some(stage),
			received: Vec::new(),
			sent: bytes.len(),
			after: Vec::new(),
		};
		(checked, bytes)
	}

	/// Feed one read and return the response, checking that the handshake refuses only a
	/// foreign version, completes exactly when the peer's three packets have arrived, hands
	/// back every byte after them, and sends each of its own packets once.
	fn feed(mut self, read: &[u8]) -> Result<(Self, Vec<u8>), HandshakeError> {
		let Some(mut stage) = self.stage.take() else {
			self.after.extend_from_slice(read);
			return Ok((self, Vec::new()));
		};
		let first = self.received.is_empty();
		self.received.extend_from_slice(read);
		let (response, done) = match feed(&mut stage, read) {
			Ok(step) => step,
			Err(error) => {
				assert!(
					first && self.received[0] != VERSION,
					"refused a handshake that opened with version {}",
					self.received[0]
				);
				return Err(error);
			}
		};
		assert_eq!(
			self.received[0], VERSION,
			"accepted a handshake that opened with a foreign version"
		);

		// The previous read left the handshake in progress, so it held fewer bytes.
		assert_eq!(
			done,
			self.received.len() >= HANDSHAKE_LENGTH,
			"completed or not after {} bytes",
			self.received.len()
		);
		if done {
			self.after = stage.remaining().to_vec();
			assert_eq!(
				self.after,
				self.received[HANDSHAKE_LENGTH..],
				"kept or invented bytes past the handshake"
			);
		} else {
			self.stage = Some(stage);
		}
		self.sent += response.len();
		// Packets 0 and 1 go out by the first read, and packet 2 once the peer's packet 1 is in.
		let packet_2 = if self.received.len() > PACKET_LENGTH {
			PACKET_LENGTH
		} else {
			0
		};
		assert_eq!(
			self.sent,
			1 + PACKET_LENGTH + packet_2,
			"sent the wrong bytes after receiving {}",
			self.received.len()
		);
		Ok((self, response))
	}
}

/// Seeded peers, simple-handshake packet streams, and ffmpeg's side of each captured connection,
/// each fed to the opposite side, plus real peers sending data after their handshakes.
pub(super) fn seeds() -> Vec<Seed> {
	let mut seeds = Vec::new();
	let mut seed = |mode: u8, split: u8, input: &[u8]| {
		let mut data = vec![mode, split];
		data.extend_from_slice(input);
		seeds.push(Seed {
			target: "rtmp_handshake",
			data,
		});
	};
	let tail = b"after the handshake";

	for side in [0, 1] {
		let mut bytes = opening(1);
		// Packet 2 goes unverified, so any packet completes the handshake.
		bytes.extend_from_slice(&[0; PACKET_LENGTH]);
		bytes.extend_from_slice(tail);
		for split in [0, 4] {
			seed(side, split, &bytes);
		}

		// A simple-handshake peer whose packet 1 carries no digest.
		let mut original = vec![VERSION];
		original.extend_from_slice(&[0; 2 * PACKET_LENGTH]);
		seed(side, 1, &original);
	}
	for (mode, capture) in CAPTURES {
		let side = match mode {
			0 => 0,
			_ => 1,
		};
		seed(side, 4, &capture[..HANDSHAKE_LENGTH + 16]);
	}
	for side in [2, 3] {
		for (peer_seed, split) in [(0, 0), (1, 1), (2, 7)] {
			seed(side | peer_seed << 2, split, tail);
		}
	}
	seeds
}
