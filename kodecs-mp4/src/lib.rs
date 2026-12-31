//! Record, recover, stream and index ISO base media files without performing I/O.
//!
//! Use [fmp4::Mux] and [fmp4::Demux] for fragments, [mp4::Writer] and
//! [mp4::Repair] for recordings, and [mp4::Index] or [mp4::Indexer] for playback.
//! [Init] and [Fragment] inspect borrowed metadata. Codec records stay opaque.
//!
//! Rattle proves termination and freedom from panics for the native MIR against
//! its 64-bit `core` and `alloc` model. This excludes the `mir2rs` translation,
//! its isolated generated runtime (the only unsafe code), and the Rust adapters.
//! Tests, fuzzing and differential comparisons exercise those separately. The
//! proofs do not establish format conformance or the durability of caller I/O.
#![deny(unsafe_code)]
#![warn(missing_docs)]
#![expect(
	clippy::allow_attributes,
	clippy::allow_attributes_without_reason,
	reason = "mir2rs emits its own lint attributes"
)]
#![allow(
	unnameable_types,
	reason = "mir2rs keeps internal signal payloads public inside its generated module"
)]
include!(concat!(env!("OUT_DIR"), "/private.rs"));

mod boxes;
mod error;
pub mod fmp4;
#[doc(hidden)]
pub mod fuzz;
mod inspect;
pub mod mp4;
mod tables;
#[cfg(test)]
mod test;
mod writer;

pub use error::{Error, FourCC, Result};
pub use inspect::{Audio, Defaults, Esds, Fragment, FragmentTrack, Init, SampleEntry, Track, Visual};

// These handles contain generated `UnsafeCell` state. Shared generated methods
// inspect it, and all state-changing methods require exclusive access.
impl std::panic::RefUnwindSafe for api::Budget {}
impl std::panic::RefUnwindSafe for api::Timeline {}
impl std::panic::RefUnwindSafe for api::Recording {}
impl std::panic::RefUnwindSafe for api::Recovery {}
impl std::panic::RefUnwindSafe for api::Stream {}

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
