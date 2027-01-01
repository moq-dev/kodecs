//! Opus in Rust, ported from scalar libopus 1.6.1.
//!
//! [`Decoder`] supports mono, stereo, and multistream [`Mapping`]s, and [`Encoder`] mono and
//! stereo. Both accept interleaved `f32` or signed `i16` PCM. The [`packet`] module reads packet framing.
//!
//! The codec is a private translation of Rattle code, proven free of panics and out-of-bounds
//! accesses. The handwritten Rust around it forbids `unsafe`, which only that translation uses.
//!
//! ```
//! use kodecs_opus::{Application, Channels, Decoder, Encoder, Mapping, SampleRate};
//!
//! let mut encoder = Encoder::new(SampleRate::Hz48000, Channels::Mono, Application::Voip)?;
//! let mut decoder = Decoder::new(SampleRate::Hz48000, &Mapping::mono())?;
//! let mut packet = [0; 4000];
//! let len = encoder.encode_float(&[0.0; 960], &mut packet)?;
//! let mut pcm = [0.0; 960];
//! assert_eq!(decoder.decode_float(&packet[..len], &mut pcm)?, 960);
//! assert_eq!(decoder.final_range(), encoder.final_range());
//! # Ok::<(), kodecs_opus::Error>(())
//! ```
#![expect(
	clippy::allow_attributes,
	clippy::allow_attributes_without_reason,
	reason = "mir2rs generates its own lint attributes"
)]

include!(concat!(env!("OUT_DIR"), "/generated/private.rs"));

// mir2rs asserts this of a handle only if it owns nothing that could change through a `&`. MIR has just an address for the
// `&'static [u8; N]` of SILK's codebooks, so it can't tell. Those are constants, and every change takes `&mut`.
impl std::panic::RefUnwindSafe for api::Streams {}
impl std::panic::RefUnwindSafe for api::OpusEncoder {}

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

#[cfg(feature = "internals")]
#[doc(hidden)]
#[forbid(unsafe_code)]
#[warn(clippy::allow_attributes, clippy::allow_attributes_without_reason)]
pub mod internals;
#[forbid(unsafe_code)]
#[warn(clippy::allow_attributes, clippy::allow_attributes_without_reason)]
mod safe;

pub use safe::{Application, Channels, Decoder, Encoder, Error, Gain, InbandFec, Mapping, SampleRate, Signal, packet};
