//! Sans-IO FLV v1 file framing, bare tag bodies and Enhanced RTMP.
//!
//! Rattle proves termination and absence of panics in the native core's MIR
//! for 64-bit core and alloc. Translation, the generated runtime, the safe
//! Rust slice adapters and wire compatibility are tested separately.
#![doc = include_str!("../README.md")]
#![deny(unsafe_code)]

// mir2rs expects these private modules at the crate root. Only the generated
// translation and runtime can use unsafe. Its entry points stay crate-private.
include!(concat!(env!("OUT_DIR"), "/modules.rs"));

#[forbid(unsafe_code)]
mod shell;
pub use shell::*;

#[cfg(test)]
#[forbid(unsafe_code)]
mod tests;
