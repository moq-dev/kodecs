//! Opus in safe Rust, ported from scalar libopus 1.6.1.
//!
//! [`Decoder`] supports mono, stereo, and multistream [`Mapping`]s, and [`Encoder`] mono and
//! stereo. Both accept interleaved `f32` or signed `i16` PCM. The [`packet`] module reads packet framing.
//!
//! The crate forbids `unsafe` code.
//!
//! ```
//! use kodecs_opus::{Application, Decoder, Encoder, Mapping};
//!
//! let mut encoder = Encoder::new(48_000, 1, Application::Voip)?;
//! let mut decoder = Decoder::new(48_000, &Mapping::family0(1)?)?;
//! let mut packet = [0; 4000];
//! let len = encoder.encode_float(&[0.0; 960], &mut packet)?;
//! let mut pcm = [0.0; 960];
//! assert_eq!(decoder.decode_float(&packet[..len], &mut pcm)?, 960);
//! assert_eq!(decoder.final_range(), encoder.final_range());
//! # Ok::<(), kodecs_opus::Error>(())
//! ```
#![forbid(unsafe_code)]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

#[cfg(feature = "internals")]
#[doc(hidden)]
pub mod internals;
mod safe;

pub use safe::{Application, Decoder, Encoder, Error, Mapping, Signal, packet};
