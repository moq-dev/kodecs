//! RTMP's simple C0/C1/C2 and S0/S1/S2 handshake.
//!
//! The handshake uses version 3, a zero timestamp and version field in packet 1, random padding,
//! and echoes the peer's packet 1 as packet 2. Packet 2 is deliberately opaque per the RTMP
//! simple-handshake protocol.

mod errors;

pub(crate) use self::errors::HandshakeError;

use std::fmt;

const RTMP_PACKET_SIZE: usize = 1536;
/// The only RTMP version we speak: plaintext, with no encryption.
const RTMP_VERSION: u8 = 3;

/// Outcome of advancing an in-progress RTMP [`Handshake`] with incoming bytes.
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

#[derive(Debug)]
pub(crate) struct Initial;
#[derive(Debug)]
pub(crate) struct WaitingForP0;
#[derive(Debug)]
pub(crate) struct WaitingForP1 {
	input_buffer: Vec<u8>,
}
#[derive(Debug)]
pub(crate) struct WaitingForP2 {
	input_buffer: Vec<u8>,
}

#[derive(Debug)]
pub(crate) enum HandshakeInProgress {
	WaitingForP0(Handshake<WaitingForP0>),
	WaitingForP1(Handshake<WaitingForP1>),
	WaitingForP2(Handshake<WaitingForP2>),
}

impl HandshakeInProgress {
	pub(crate) fn process_bytes(self, data: &[u8]) -> Result<HandshakeStep, HandshakeError> {
		match self {
			Self::WaitingForP0(h) => h.process_bytes(data),
			Self::WaitingForP1(h) => h.process_bytes(data),
			Self::WaitingForP2(h) => h.process_bytes(data),
		}
	}

	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self) {
		match self {
			Self::WaitingForP0(_) => {}
			Self::WaitingForP1(h) => h.assert_bounded(),
			Self::WaitingForP2(h) => h.assert_bounded(),
		}
	}
}

pub(crate) struct Handshake<S = Initial> {
	rng: Box<DeterministicRng>,
	state: S,
}

struct DeterministicRng {
	state: [u64; 4],
}

impl DeterministicRng {
	fn from_seed(seed: [u8; 32]) -> Self {
		Self {
			state: std::array::from_fn(|index| {
				u64::from_le_bytes(seed[index * 8..][..8].try_into().unwrap())
					^ 0x9e37_79b9_7f4a_7c15_u64.wrapping_mul(index as u64 + 1)
			}),
		}
	}

	#[cfg(any(test, feature = "fuzz"))]
	fn from_u64(seed: u64) -> Self {
		Self::from_seed([seed.to_le_bytes(); 4].concat().try_into().unwrap())
	}

	fn fill_bytes(&mut self, output: &mut [u8]) {
		for chunk in output.chunks_mut(8) {
			let mut x = self.state[0];
			x ^= x << 13;
			x ^= x >> 7;
			x ^= x << 17;
			self.state.rotate_left(1);
			self.state[3] ^= x;
			chunk.copy_from_slice(&x.to_le_bytes()[..chunk.len()]);
		}
	}
}

impl<S: fmt::Debug> fmt::Debug for Handshake<S> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Handshake")
			.field("state", &self.state)
			.finish_non_exhaustive()
	}
}

impl<S> Handshake<S> {
	fn transition<N>(self, state: N) -> Handshake<N> {
		Handshake { rng: self.rng, state }
	}
}

impl Handshake<Initial> {
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn with_seed(seed: u64) -> Self {
		Self::from_rng(Box::new(DeterministicRng::from_u64(seed)))
	}

	pub(crate) fn from_seed(seed: [u8; 32]) -> Self {
		Self::from_rng(Box::new(DeterministicRng::from_seed(seed)))
	}

	fn from_rng(rng: Box<DeterministicRng>) -> Self {
		Self { rng, state: Initial }
	}

	/// Creates packets 0 and 1 and advances to [`WaitingForP0`].
	pub(crate) fn generate_outbound_p0_and_p1(mut self) -> (Handshake<WaitingForP0>, Vec<u8>) {
		let mut p1 = [0_u8; RTMP_PACKET_SIZE];
		self.rng.fill_bytes(&mut p1[8..]);
		let mut output = Vec::with_capacity(1 + RTMP_PACKET_SIZE);
		output.push(RTMP_VERSION);
		output.extend_from_slice(&p1);
		(self.transition(WaitingForP0), output)
	}

	pub(crate) fn process_bytes(self, data: &[u8]) -> Result<HandshakeStep, HandshakeError> {
		if data.first().is_some_and(|&version| version != RTMP_VERSION) {
			return Err(HandshakeError::BadVersionId);
		}
		let (next, mut response_bytes) = self.generate_outbound_p0_and_p1();
		match next.process_bytes(data)? {
			HandshakeStep::InProgress {
				handshake,
				response_bytes: more,
			} => {
				response_bytes.extend(more);
				Ok(HandshakeStep::InProgress {
					handshake,
					response_bytes,
				})
			}
			HandshakeStep::Completed {
				response_bytes: more,
				remaining_bytes,
			} => {
				response_bytes.extend(more);
				Ok(HandshakeStep::Completed {
					response_bytes,
					remaining_bytes,
				})
			}
		}
	}
}

impl Handshake<WaitingForP0> {
	/// Processes incoming bytes starting with the peer's P0 version byte.
	pub(crate) fn process_bytes(self, data: &[u8]) -> Result<HandshakeStep, HandshakeError> {
		let Some((&version, rest)) = data.split_first() else {
			return Ok(HandshakeStep::InProgress {
				handshake: HandshakeInProgress::WaitingForP0(self),
				response_bytes: Vec::new(),
			});
		};

		if version != RTMP_VERSION {
			return Err(HandshakeError::BadVersionId);
		}

		let next = self.transition(WaitingForP1 {
			input_buffer: Vec::with_capacity(RTMP_PACKET_SIZE),
		});
		next.process_bytes(rest)
	}
}

impl Handshake<WaitingForP1> {
	/// Processes incoming bytes until P1 is complete, then continues into [`WaitingForP2`].
	pub(crate) fn process_bytes(mut self, data: &[u8]) -> Result<HandshakeStep, HandshakeError> {
		self.state.input_buffer.extend_from_slice(data);
		if self.state.input_buffer.len() < RTMP_PACKET_SIZE {
			return Ok(HandshakeStep::InProgress {
				handshake: HandshakeInProgress::WaitingForP1(self),
				response_bytes: Vec::new(),
			});
		}

		let mut received_packet_1 = [0_u8; RTMP_PACKET_SIZE];
		received_packet_1.copy_from_slice(&self.state.input_buffer[..RTMP_PACKET_SIZE]);
		self.state.input_buffer.drain(..RTMP_PACKET_SIZE);
		let p2_response = received_packet_1.to_vec();

		let input_buffer = std::mem::take(&mut self.state.input_buffer);
		let next = self.transition(WaitingForP2 { input_buffer });
		match next.process_bytes(&[])? {
			HandshakeStep::InProgress {
				handshake,
				response_bytes: _,
			} => Ok(HandshakeStep::InProgress {
				handshake,
				response_bytes: p2_response,
			}),
			HandshakeStep::Completed {
				response_bytes: _,
				remaining_bytes,
			} => Ok(HandshakeStep::Completed {
				response_bytes: p2_response,
				remaining_bytes,
			}),
		}
	}

	/// Panics if the handshake holds a whole P1 it should have consumed.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self) {
		assert!(
			self.state.input_buffer.len() < RTMP_PACKET_SIZE,
			"{} handshake bytes buffered",
			self.state.input_buffer.len()
		);
	}
}

impl Handshake<WaitingForP2> {
	/// Processes incoming bytes until P2 is complete, consuming the handshake.
	pub(crate) fn process_bytes(mut self, data: &[u8]) -> Result<HandshakeStep, HandshakeError> {
		self.state.input_buffer.extend_from_slice(data);
		if self.state.input_buffer.len() < RTMP_PACKET_SIZE {
			return Ok(HandshakeStep::InProgress {
				handshake: HandshakeInProgress::WaitingForP2(self),
				response_bytes: Vec::new(),
			});
		}

		self.state.input_buffer.drain(..RTMP_PACKET_SIZE);
		Ok(HandshakeStep::Completed {
			response_bytes: Vec::new(),
			remaining_bytes: self.state.input_buffer,
		})
	}

	/// Panics if the handshake holds a whole P2 it should have consumed.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self) {
		assert!(
			self.state.input_buffer.len() < RTMP_PACKET_SIZE,
			"{} handshake bytes buffered",
			self.state.input_buffer.len()
		);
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
		let mut state = HandshakeInProgress::WaitingForP0(Handshake::with_seed(2).generate_outbound_p0_and_p1().0);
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
