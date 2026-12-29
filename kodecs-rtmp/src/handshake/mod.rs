//! RTMP's simple C0/C1/C2 and S0/S1/S2 handshake.
//!
//! The handshake uses version 3, a zero timestamp and version field in packet 1, random padding,
//! and echoes the peer's packet 1 as packet 2. Packet 2 is deliberately opaque per the RTMP
//! simple-handshake protocol.

mod errors;

pub(crate) use self::errors::HandshakeError;

use crate::api;
use std::fmt;

const RTMP_PACKET_SIZE: usize = 1536;
/// Outcome of advancing an in-progress RTMP [`Handshake`] with incoming bytes.
#[expect(
	clippy::large_enum_variant,
	reason = "the handshake keeps one state transition at a time"
)]
#[derive(Debug)]
pub(crate) enum HandshakeStep {
	InProgress {
		handshake: HandshakeInProgress,
		response_bytes: Vec<u8>,
	},
	Completed {
		response_bytes: Vec<u8>,
		remaining_bytes: Vec<u8>,
	},
}

pub(crate) struct Handshake(DeterministicRng);

pub(crate) struct HandshakeInProgress(api::Handshake);

struct DeterministicRng {
	state: [u64; 4],
}

impl DeterministicRng {
	const LANE_XOR: u64 = 0x9e37_79b9_7f4a_7c15;

	fn from_seed(seed: [u8; 32]) -> Self {
		Self {
			state: std::array::from_fn(|index| {
				u64::from_le_bytes(seed[index * 8..][..8].try_into().unwrap())
					^ Self::LANE_XOR.wrapping_mul(index as u64 + 1)
			}),
		}
	}

	#[cfg(any(test, feature = "fuzz"))]
	fn from_u64(seed: u64) -> Self {
		Self::from_seed([seed.to_le_bytes(); 4].concat().try_into().unwrap())
	}

	fn fill_bytes(&mut self, output: &mut [u8]) {
		for chunk in output.chunks_mut(8) {
			// Mix the next lane before the xorshift. Rotating the lanes below means every
			// output eventually depends on all four, and a zero lane cannot stay zero when
			// another lane is live.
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

impl fmt::Debug for Handshake {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str("Handshake { state: Initial, .. }")
	}
}

impl fmt::Debug for HandshakeInProgress {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("HandshakeInProgress").finish_non_exhaustive()
	}
}

impl Handshake {
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn with_seed(seed: u64) -> Self {
		Self(DeterministicRng::from_u64(seed))
	}

	pub(crate) fn from_seed(seed: [u8; 32]) -> Self {
		Self(DeterministicRng::from_seed(seed))
	}

	fn begin(mut self) -> HandshakeInProgress {
		let mut random = [0; RTMP_PACKET_SIZE - 8];
		self.0.fill_bytes(&mut random);
		HandshakeInProgress(api::Handshake::new(&random).expect("one packet of random padding"))
	}

	pub(crate) fn generate_outbound_p0_and_p1(self) -> (HandshakeInProgress, Vec<u8>) {
		let mut handshake = self.begin();
		let mut output = Vec::with_capacity(1 + RTMP_PACKET_SIZE);
		let _ = handshake.0.start(&mut output);
		(handshake, output)
	}

	pub(crate) fn process_bytes(self, data: &[u8]) -> Result<HandshakeStep, HandshakeError> {
		self.begin().process_bytes(data)
	}
}

impl HandshakeInProgress {
	pub(crate) fn process_bytes(mut self, data: &[u8]) -> Result<HandshakeStep, HandshakeError> {
		let mut response_bytes = Vec::new();
		match self.0.process(data, &mut response_bytes) {
			Ok(false) => Ok(HandshakeStep::InProgress {
				handshake: self,
				response_bytes,
			}),
			Ok(true) => Ok(HandshakeStep::Completed {
				response_bytes,
				remaining_bytes: self.0.remaining().to_vec(),
			}),
			Err(api::HandshakeError::BadVersion) => Err(HandshakeError::BadVersionId),
			Err(api::HandshakeError::Finished) => unreachable!("completion and errors consume the handshake"),
			Err(api::HandshakeError::OutOfMemory) => Err(HandshakeError::OutOfMemory),
		}
	}

	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self) {
		assert!(self.0.remaining().len() < RTMP_PACKET_SIZE);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn simple_handshake_roundtrip() {
		let (client, c01) = Handshake::with_seed(1).generate_outbound_p0_and_p1();
		let (server, s012) = match Handshake::with_seed(2).process_bytes(&c01).unwrap() {
			HandshakeStep::InProgress {
				handshake,
				response_bytes,
			} => (handshake, response_bytes),
			_ => panic!("server completed too early"),
		};
		assert_eq!(s012.len(), 3073);
		let c2 = match client.process_bytes(&s012).unwrap() {
			HandshakeStep::Completed {
				response_bytes,
				remaining_bytes,
			} => {
				assert!(remaining_bytes.is_empty());
				response_bytes
			}
			_ => panic!("client did not complete"),
		};
		assert_eq!(c2.len(), RTMP_PACKET_SIZE);
		assert!(matches!(
			server.process_bytes(&c2).unwrap(),
			HandshakeStep::Completed { .. }
		));
	}

	#[test]
	fn partial_chunks_and_leftovers() {
		let (_, c01) = Handshake::with_seed(1).generate_outbound_p0_and_p1();
		let mut state = Handshake::with_seed(2).generate_outbound_p0_and_p1().0;
		for chunk in c01.chunks(17) {
			state = match state.process_bytes(chunk).unwrap() {
				HandshakeStep::InProgress { handshake, .. } => handshake,
				HandshakeStep::Completed { .. } => panic!(),
			};
		}
	}

	#[test]
	fn returns_bytes_after_the_handshake() {
		let (_, c01) = Handshake::with_seed(1).generate_outbound_p0_and_p1();
		let tail = b"after handshake";
		let server = Handshake::with_seed(2);
		let server = match server.process_bytes(&c01).unwrap() {
			HandshakeStep::InProgress {
				handshake,
				response_bytes: _,
			} => handshake,
			_ => panic!(),
		};
		let mut c2 = vec![0; RTMP_PACKET_SIZE];
		c2.extend_from_slice(tail);
		match server.process_bytes(&c2).unwrap() {
			HandshakeStep::Completed { remaining_bytes, .. } => assert_eq!(remaining_bytes, tail),
			_ => panic!(),
		}
	}

	#[test]
	fn rejects_bad_version() {
		assert!(matches!(
			Handshake::with_seed(1).process_bytes(&[4]),
			Err(HandshakeError::BadVersionId)
		));
	}
}

#[cfg(test)]
mod test;
