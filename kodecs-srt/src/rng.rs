use std::{
	fmt::{self, Debug, Formatter},
	hash::{Hash, Hasher},
};

use chacha20::ChaCha12Rng;
use rand::{RngExt, SeedableRng, distr::StandardUniform, prelude::Distribution};

use crate::{
	api,
	packet::{SeqNumber, SocketId},
};

/// Every protocol-visible random value: socket ids, sequence numbers, cookie keys, salts, and
/// stream keys. The driver supplies one seed per call or listener.
/// `Debug` hides its state, which would predict every key it draws next.
///
/// `rand`'s `StdRng`, unwrapped: that hides the state a copy for model checks needs.
#[derive(PartialEq, Eq)]
pub(crate) struct Rng(ChaCha12Rng);

impl Rng {
	pub(crate) fn from_seed(seed: [u8; 32]) -> Self {
		Self(ChaCha12Rng::from_seed(seed))
	}

	/// An independent generator for a connection or session to own.
	pub(crate) fn fork(&mut self) -> Self {
		Self(ChaCha12Rng::from_rng(&mut self.0))
	}

	pub(crate) fn random<T>(&mut self) -> T
	where
		StandardUniform: Distribution<T>,
	{
		self.0.random()
	}

	/// Where a stream begins.
	pub(crate) fn sequence(&mut self) -> SeqNumber {
		SeqNumber::new_truncate(self.random())
	}

	/// Never zero, which a handshake reserves for a peer that doesn't know the socket yet.
	pub(crate) fn socket(&mut self) -> SocketId {
		loop {
			let id = self.random();
			if api::valid_socket(id) {
				return SocketId(id);
			}
		}
	}
}

/// The same generator at the same point in its stream.
impl Clone for Rng {
	fn clone(&self) -> Self {
		let mut rng = ChaCha12Rng::from_seed(self.0.get_seed());
		rng.set_stream(self.0.get_stream());
		rng.set_word_pos(self.0.get_word_pos());
		Self(rng)
	}
}

/// Hashes the point in the stream that `Eq` compares.
impl Hash for Rng {
	fn hash<H: Hasher>(&self, state: &mut H) {
		self.0.get_seed().hash(state);
		self.0.get_stream().hash(state);
		self.0.get_word_pos().hash(state);
	}
}

impl Debug for Rng {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		f.write_str("Rng")
	}
}

/// A generator with a fresh fixed seed per call, so a test draws distinct keys yet replays: the
/// seeds count per thread, and the test harness runs each test on its own.
#[cfg(test)]
pub(crate) fn test_rng() -> Rng {
	thread_local! {
		static SEED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
	}
	Rng(ChaCha12Rng::seed_from_u64(SEED.replace(SEED.get() + 1)))
}
