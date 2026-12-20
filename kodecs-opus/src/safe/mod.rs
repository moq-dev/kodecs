//! Scalar, non-ML Opus core, ported from libopus 1.6.1.
#![forbid(unsafe_code)]

mod celt;
mod config;
mod decoder;
mod encoder;
mod error;
pub(crate) mod math;
mod multistream;
pub mod packet;
pub(crate) mod range;
mod silk;
mod soft_clip;

pub use encoder::{Application, Encoder, Signal};
pub use error::Error;
pub use multistream::{Decoder, Mapping};
#[cfg(feature = "internals")]
pub(crate) use silk::encoder::internals as silk_internals;
#[cfg(feature = "internals")]
pub(crate) use {celt::internals as celt_internals, encoder::internals as encoder_internals};

/// Build a fixed buffer one element at a time, without a full-size stack temporary.
fn heap_array<T, const N: usize>(init: impl FnMut() -> T) -> Result<Box<[T; N]>, Error> {
	let mut values = Vec::new();
	values.try_reserve_exact(N).map_err(|_| Error::AllocFail)?;
	values.resize_with(N, init);
	values.into_boxed_slice().try_into().map_err(|_| Error::Internal)
}

#[test]
fn codec_state_stays_small() {
	// Even optimized builds should catch a stereo 20 ms buffer moving back inline.
	const STEREO_FRAME: usize = size_of::<[f32; 2 * 960]>();
	assert!(size_of::<Encoder>() < STEREO_FRAME);
	assert!(size_of::<decoder::Stream>() < STEREO_FRAME);
	assert!(size_of::<Decoder>() < STEREO_FRAME);
}
