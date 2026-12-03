use rand::Rng;
use rand::distr::{Distribution, StandardUniform};

use std::fmt;

/// A newtype wrapper for strongly-typed SocketIDs
#[derive(Copy, Clone, Eq, PartialEq, Hash)]
pub struct SocketId(pub u32);

impl Distribution<SocketId> for StandardUniform {
	fn sample<R: Rng + ?Sized>(&self, rng: &mut R) -> SocketId {
		SocketId(rng.next_u32())
	}
}

impl fmt::Debug for SocketId {
	fn fmt(&self, f: &mut fmt::Formatter) -> Result<(), fmt::Error> {
		write!(f, "SRT#{:08X}", self.0)
	}
}
