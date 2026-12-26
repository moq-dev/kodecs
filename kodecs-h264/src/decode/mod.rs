//! The decoder for progressive 8-bit 4:2:0 streams up to High profile.
//!
//! Verus checks bounds in the CAVLC residual and macroblock parsers, reference picture management,
//! and picture sizing. It also proves that luma `filter` and `blend` calls through `mc::interpolate`
//! meet their memory contracts. Tests compare the kernels with scalar twins, including the
//! `unsafe` SIMD paths outside Verus in `Kernels::chroma`, `mc::simd::weighted`, `deblock.rs`,
//! `deblock/strength.rs`, `transform.rs`, and `transform/simd.rs`. Fuzzing checks for panics
//! on hostile input.

#[cfg(not(verus_keep_ghost))]
macro_rules! proof {
	($($proof:tt)*) => {};
}

pub(crate) mod cavlc;
pub(crate) mod macroblock;
pub(crate) mod mc;
pub(crate) mod picture;
mod refs;
pub(crate) mod tables;

#[cfg(not(verus_keep_ghost))]
pub(crate) mod cabac;
#[cfg(not(verus_keep_ghost))]
pub(crate) mod deblock;
#[cfg(not(verus_keep_ghost))]
mod decoder;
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
pub use decoder::{Config, Decoder, Decoding};
#[cfg(all(any(test, fuzzing), not(verus_keep_ghost)))]
pub use mc::fuzz::{Memory, kernels};
pub use picture::{Picture, PlaneRef};
