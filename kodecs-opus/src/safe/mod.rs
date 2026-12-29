//! The public API over the codec in Rattle, which leaves allocation to it.

mod decoder;
mod encoder;
mod error;
pub mod packet;
#[cfg(test)]
mod test;
#[cfg(feature = "internals")]
pub(crate) mod workloads;

pub use decoder::{Decoder, Gain, Mapping};
pub use encoder::{Application, Channels, Encoder, InbandFec, Signal};
pub use error::Error;

/// Opus input or output sample rate in samples per second per channel.
pub use crate::api::SampleRate;

impl SampleRate {
	/// Samples per second per channel.
	pub const fn hz(self) -> u32 {
		match self {
			Self::Hz8000 => 8000,
			Self::Hz12000 => 12000,
			Self::Hz16000 => 16000,
			Self::Hz24000 => 24000,
			Self::Hz48000 => 48000,
		}
	}
}

impl TryFrom<u32> for SampleRate {
	type Error = Error;

	fn try_from(hz: u32) -> Result<Self, Error> {
		crate::api::sample_rate(hz).ok_or(Error::BadArg)
	}
}

/// Build a fixed buffer one element at a time, without a full-size stack temporary.
fn heap_array<T, const N: usize>(init: impl FnMut() -> T) -> Result<Box<[T; N]>, Error> {
	let mut values = Vec::new();
	values.try_reserve_exact(N).map_err(|_| Error::AllocFail)?;
	values.resize_with(N, init);
	values.into_boxed_slice().try_into().map_err(|_| Error::Internal)
}

/// A deterministic pseudo-random sequence in [-1, 1), for kernels' tests and benchmarks.
#[cfg(any(test, feature = "internals"))]
fn noise(len: usize, seed: u32) -> Vec<f32> {
	let mut state = seed;
	(0..len)
		.map(|_| {
			state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
			(state >> 8) as f32 / (1u32 << 23) as f32 - 1.0
		})
		.collect()
}
