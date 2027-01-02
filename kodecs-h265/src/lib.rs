//! H.265 bitstream syntax, generic decoded picture buffer ([`dpb`]), and an opt-in software
//! decoder (`features = ["decode"]`), generated from proven native Rattle sources.
//!
//! Without `decode`, the crate exposes header parsing ([`Parser`], [`Sps`], [`SpsMetadata`],
//! [`Pps`], [`Vps`], [`SliceHeader`], [`Units`], [`Nalu`], [`PocTracker`]), header writing
//! ([`VpsBuilder`], [`SpsBuilder`], [`PpsBuilder`], [`SliceHeaderBuilder`]), and the generic
//! [`dpb::Dpb`], so hardware decoders pay zero software-decoder compile or binary cost.
#![cfg_attr(
	feature = "decode",
	doc = "\nWith `features = [\"decode\"]`, [`Decoder`] decodes progressive 8-bit 4:2:0 streams of the Main\nprofile up to level 6.2 and outputs [`DecodedPicture`]s in output order with cropped I420 views\n([`Yuv420`], [`PlaneRef`]). Nothing is concealed: damaged or missing-reference pictures are\nreported in [`AccessUnit::lost`], and unsupported profiles or formats return\n[`DecodeError::Unsupported`]. [`Sps::check_decoder_scope`] checks an SPS against the decoder's\nscope ahead of time.\n"
)]
#![cfg_attr(
	not(feature = "decode"),
	doc = "\nWith `features = [\"decode\"]`, `Decoder` decodes progressive 8-bit 4:2:0 streams of the Main\nprofile up to level 6.2 and outputs `DecodedPicture`s in output order with cropped I420 views\n(`Yuv420`, `PlaneRef`). Nothing is concealed: damaged or missing-reference pictures are\nreported in `AccessUnit::lost`, and unsupported profiles or formats return\n`DecodeError::Unsupported`. `Sps::check_decoder_scope` checks an SPS against the decoder's\nscope ahead of time.\n"
)]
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
#![cfg_attr(docsrs, feature(doc_cfg))]
#![expect(
	clippy::allow_attributes,
	clippy::allow_attributes_without_reason,
	reason = "mir2rs emits its own lint attributes in the generated modules"
)]

#[cfg(all(doctest, feature = "decode"))]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

/// Mechanical compile-fail guards for the public non-exhaustive decode types.
#[cfg(all(doctest, feature = "decode"))]
#[doc(hidden)]
mod __decode_non_exhaustive_doctests {
	/// An external caller must include a wildcard when matching [`DecodeError`](crate::DecodeError).
	///
	/// ```compile_fail,E0004
	/// use kodecs_h265::DecodeError;
	///
	/// fn inspect(error: DecodeError) {
	///     match error {
	///         DecodeError::Parse(_) => {}
	///         DecodeError::Unsupported(_) => {}
	///         DecodeError::Dpb(_) => {}
	///         DecodeError::Incomplete => {}
	///     }
	/// }
	/// ```
	pub fn decode_error() {}

	/// An external caller cannot destructure [`AccessUnit`](crate::AccessUnit) without `..`.
	///
	/// ```compile_fail,E0638
	/// use kodecs_h265::AccessUnit;
	///
	/// fn inspect(unit: AccessUnit) {
	///     let AccessUnit { picture, lost } = unit;
	///     let _ = (picture, lost);
	/// }
	/// ```
	pub fn access_unit() {}
}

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

#[cfg(feature = "decode")]
#[forbid(unsafe_code)]
mod decode;
#[cfg(feature = "decode")]
#[cfg_attr(docsrs, doc(cfg(feature = "decode")))]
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
