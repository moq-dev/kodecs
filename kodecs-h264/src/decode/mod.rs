//! The decoder for progressive 8-bit 4:2:0 streams up to High profile.
//!
//! What is trusted, from the inside out:
//!
//! - Rattle proves that the `decode_*.rt` cores end without a panic, an overflow, or an access out of
//!   bounds, for any input: slice data with either entropy coding, motion vectors and direct
//!   prediction, weighting, residuals and reconstruction (`decode_slice`, `decode_slice_cabac`,
//!   `decode_inter`, `decode_residual`), and the policy that headers alone decide (`decode_policy`).
//!   The proofs are of 64-bit MIR, and don't say that a sample is the right one.
//! - `mir2rs` translates that MIR to Rust over a private unsafe runtime. Both are only tested, by
//!   replaying what Rattle's interpreter answered (`cases`) and by differential tests.
//! - The Rust here is a shell without `unsafe`: it owns the pictures and their reference lists, the
//!   output queue, and a unit's bytes as they arrive (`decoder`), and lends them to the cores
//!   (`slice`). Unit tests check it, and the cores check every slice that it lends them.
//! - Conformance, reference, fuzz, and sanitizer runs check the complete decoder.
#![forbid(unsafe_code)]

pub(crate) mod cavlc;
#[cfg(any(test, feature = "encode"))]
pub(crate) mod macroblock;
pub(crate) mod mc;
pub(crate) mod picture;
pub(crate) mod tables;

#[cfg(any(test, feature = "internals"))]
pub(crate) mod cabac;
#[cfg(any(test, feature = "internals"))]
pub(crate) mod cases;
pub(crate) mod deblock;
mod decoder;
mod error;
#[cfg(any(test, feature = "encode"))]
pub(crate) mod intra;
mod sei;
pub(crate) mod slice;
pub(crate) mod state;
#[cfg(any(test, feature = "encode"))]
pub(crate) mod transform;
mod unescape;

pub use decoder::{AccessUnit, Config, Decoder, Decoding};
pub use error::Error;
#[cfg(any(test, all(fuzzing, mir2rs_test_sets)))]
pub use mc::fuzz::{Memory, kernels};
pub use picture::{Picture, PlaneRef, Yuv420};
