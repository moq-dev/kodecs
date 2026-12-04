//! Opus in safe Rust, ported from scalar libopus 1.6.1.
//!
//! [`Decoder`] supports mono, stereo, and multistream [`Mapping`]s, and [`Encoder`] mono and
//! stereo. The [`packet`] module reads packet framing.
#![forbid(unsafe_code)]

mod safe;

pub use safe::{Application, Decoder, Encoder, Error, Mapping, Signal, packet};
