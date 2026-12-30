//! The decoder for progressive 8-bit 4:2:0 streams up to High profile.
//!
//! Verus checks bounds in the CAVLC residual and macroblock parsers, picture sizing, and plane padding.
//! Reference picture management is [`crate::dpb`]'s, proven in Rattle. Rattle also proves termination,
//! safety and functional contracts on the MIR for CABAC arithmetic, luma and chroma interpolation, and
//! bi-predictive weighting. The `mir2rs` translation and its private unsafe runtime are tested, as are
//! the safe Rust callers, bitstream binarizations, picture-edge clamping, single-list weighting and
//! reconstruction. Conformance streams check the complete decoder.

#[cfg(not(verus_keep_ghost))]
macro_rules! proof {
	($($proof:tt)*) => {};
}

pub(crate) mod cavlc;
pub(crate) mod macroblock;
pub(crate) mod mc;
pub(crate) mod picture;
pub(crate) mod tables;

#[cfg(not(verus_keep_ghost))]
pub(crate) mod cabac;
#[cfg(all(any(test, feature = "internals"), not(verus_keep_ghost)))]
pub(crate) mod cases;
#[cfg(not(verus_keep_ghost))]
pub(crate) mod deblock;
#[cfg(not(verus_keep_ghost))]
mod decoder;
#[cfg(not(verus_keep_ghost))]
mod error;
#[cfg(not(verus_keep_ghost))]
pub(crate) mod intra;
#[cfg(not(verus_keep_ghost))]
mod sei;
#[cfg(not(verus_keep_ghost))]
pub(crate) mod slice;
#[cfg(not(verus_keep_ghost))]
pub(crate) mod state;
#[cfg(not(verus_keep_ghost))]
pub(crate) mod transform;
#[cfg(not(verus_keep_ghost))]
mod unescape;

#[cfg(not(verus_keep_ghost))]
pub use decoder::{AccessUnit, Config, Decoder, Decoding};
#[cfg(not(verus_keep_ghost))]
pub use error::Error;
#[cfg(all(any(test, fuzzing), not(verus_keep_ghost)))]
pub use mc::fuzz::{Memory, kernels};
pub use picture::{Picture, PlaneRef, Yuv420};
