//! H.265 syntax parsing generated from proven native Rattle sources.
//!
//! The Rattle MIR is proven for 64-bit `core` and `alloc`. `mir2rs` and Rust are tested against
//! the interpreter and FFmpeg, but generated Rust is not itself part of the proof.
//!
//! # Generated code and safety
//!
//! Only the included code uses `unsafe`. The translator must preserve the following MIR
//! invariants when converting between the safe Rust API and its private representation.
//!
//! - Borrowed NAL data stays within the original live input slice. Parser writes require
//!   exclusive access. Accessors return owned copies so they never borrow replaced entries.
//! - Field offsets and active enum tags must agree with the target layout. Only initialized
//!   elements of a vector may be read, and a transferred allocation has one owner, with the
//!   same allocator, alignment, length and capacity. SIMD loads and stores must fit the
//!   buffer and use only instructions supported by the selected target.
//! - Unchecked arithmetic needs representable results, valid shifts and nonzero divisors.
//!   The runtime trusts the 64-bit MIR proof for these conditions. On narrower targets
//!   it checks width-dependent assumptions and aborts on failure. Generated layout checks
//!   reject unsupported targets at compile time.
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
