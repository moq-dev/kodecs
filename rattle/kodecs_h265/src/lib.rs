//! H.265 syntax parsing generated from proven native Rattle sources.
//!
//! The Rattle MIR is proven for 64-bit `core` and `alloc`. `mir2rs` and Rust are tested against
//! the interpreter and FFmpeg, but generated Rust is not itself part of the proof.
#![expect(
	clippy::allow_attributes,
	clippy::allow_attributes_without_reason,
	reason = "mir2rs emits its own lint attributes in the generated modules"
)]

#[cfg(rattle_packaged)]
include!("generated/lib.rs");
#[cfg(not(rattle_packaged))]
include!(concat!(env!("OUT_DIR"), "/generated/lib.rs"));
// The include above owns the entire unsafe boundary (API conversion, MIR, runtime and SIMD).
#[forbid(unsafe_code)]
#[cfg(any(test, fuzzing))]
#[doc(hidden)]
pub mod fuzz;

#[forbid(unsafe_code)]
mod error;
#[forbid(unsafe_code)]
#[cfg(test)]
mod tests;
