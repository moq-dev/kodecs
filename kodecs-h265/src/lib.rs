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
//! - The generated `Send` and `Sync` implementations require `Nalu` and `Units` to borrow
//!   only immutable bytes for the input lifetime. `Parser` owns its parameter sets. Its
//!   shared methods must only read the data in its private `UnsafeCell`. Mutation and
//!   destruction require exclusive access.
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

// Keep the translated modules private and re-export only the supported API
// below. The build script writes a `#[path]` shim so generated crate-level
// attributes remain valid while Git and packaged builds choose their own files.
include!(concat!(env!("OUT_DIR"), "/generated_shim.rs"));

// Only tests use the translated hash to check the interpreter's answers.
pub use api::{
	BitstreamRestriction, ConformanceWindow, CpbSpec, DeblockingFilter, DefaultDisplayWindow, Hrd, LongTermRefPics,
	MainLevel, Nalu, ParseError, PcmInfo, PocOutput, PocTracker, PocUpdate, Point, Pps, PpsRangeExtension,
	PpsSccExtension, PredWeightTable, ProfileInfo, ProfileTierLevel, Rect, RefPicListModification, ScalingLists,
	ShortTermRefPicSet, SliceHeader, SliceType, Sps, SpsMetadata, SpsMultilayerExtension, SpsRangeExtension,
	SpsSccExtension, SubLayerHrd, TilesInfo, Units, VideoSignal, Vps, VpsTiming, Vui, VuiTiming, au_boundary,
};
pub(crate) use api::{
	CheckedPps, CheckedSps, checked_pps, checked_sps, parse_slice, pps_syntax, reread_pps, slice_pps_id,
};
#[doc(hidden)]
pub use api::{dpb_cases, stream_cases};

// Its kernels are only there for examples and benchmarks. `Decoder` and what it gives are the API.
#[cfg(feature = "decode")]
#[doc(hidden)]
#[forbid(unsafe_code)]
pub mod decode;
#[cfg(feature = "decode")]
pub use decode::{AccessUnit, DecodeError, DecodedPicture, Decoder, PlaneRef, Yuv420};
pub mod dpb;

#[cfg(feature = "internals")]
#[doc(hidden)]
#[forbid(unsafe_code)]
pub mod internals;

#[forbid(unsafe_code)]
mod parser;
pub use parser::{Parser, Unit};

#[forbid(unsafe_code)]
mod write;
pub use write::{EncodedHeader, PpsBuilder, SliceHeaderBuilder, SpsBuilder, Tools, VpsBuilder, WriteError};

// The include above owns the entire unsafe boundary (API conversion, MIR, runtime and SIMD).
#[forbid(unsafe_code)]
#[cfg(any(test, fuzzing))]
#[doc(hidden)]
pub mod fuzz;

#[forbid(unsafe_code)]
mod error;
#[forbid(unsafe_code)]
mod poc;
#[forbid(unsafe_code)]
#[cfg(test)]
mod tests;
