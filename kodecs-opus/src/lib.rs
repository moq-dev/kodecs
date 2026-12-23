//! Opus in safe Rust, ported from scalar libopus 1.6.1.
//!
//! [`Decoder`] supports mono, stereo, and multistream [`Mapping`]s, and [`Encoder`] mono and
//! stereo. Both accept interleaved `f32` or signed `i16` PCM. The [`packet`] module reads packet framing.
//!
//! The crate forbids `unsafe` code.
#![forbid(unsafe_code)]

#[cfg(feature = "internals")]
pub mod internals;
mod safe;

pub use safe::{Application, Decoder, Encoder, Error, Mapping, Signal, packet};
