#![warn(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]

//! H.264 bitstream syntax: NAL units, sequence parameter sets with their VUI and HRD, picture
//! parameter sets, and slice headers, read and written, a [`Decoder`] for streams up to High
//! profile, and an [`Encoder`] of Constrained Baseline, Main or High I and P frames.
//!
//! Section numbers refer to ITU-T H.264 (08/2024). The parsers take frames and fields (PAFF and
//! MBAFF), 4:0:0 to 4:4:4, and bit depths up to 14, as timestamp derivation and remuxing need.
//! They refuse malformed input, frames larger than their level allows, and slice groups with an
//! [`Error`] instead of panicking, since a bitstream is untrusted, and leave data partitions B
//! and C and the SVC and MVC extensions unread.
//! [`Sps::check_decoder_scope`] tells a decoder whether a sequence is progressive 8-bit 4:2:0
//! within its level. [`SpsMetadata`] reads catalog fields from any SPS, keeping them when its
//! VUI is damaged.
//!
//! The [`Decoder`] takes progressive 8-bit 4:2:0 streams up to High profile and returns
//! [`Picture`]s in output order. It supports CAVLC and CABAC, I, P, and B slices, weighted
//! prediction, 8x8 transforms and intra prediction, and scaling matrices. It takes a picture's
//! access unit at once, or NAL units in pieces as they arrive, decoding every macroblock each
//! piece completes, and outputs a picture at its last macroblock when the stream needs no
//! reordering. It decodes the
//! base layer of an SVC or MVC stream, skipping the extensions' NAL units as the spec has a
//! decoder without them do.
//!
//! The [`Encoder`] writes Constrained Baseline streams, or with [`encode::Config::profile`] Main
//! streams coded with CABAC, at a fixed QP or a target bitrate,
//! variable or constant, as [`encode::Rate`] picks. The first frame and
//! requested key frames are IDR pictures. Each P picture predicts from the preceding
//! [`Encoder::reconstruction`], built with the decoder's prediction, transforms and deblocking.
//! [`encode::Config::threads`] codes the same stream sooner on more threads.
//!
//! The decoder and encoder sit behind the default `decode` and `encode` features; without them
//! the crate is the syntax alone. A decoder that leaves the samples to hardware can take its
//! reference marking, reference lists and output order from the `dpb` module, whose feature of
//! that name `decode` brings.
//!
//! ```
//! // libx264's Constrained Baseline SPS for 64x64 pictures at 30 fps.
//! let sps = kodecs_h264::Sps::parse(
//!     &[
//!         0x67, 0x42, 0xc0, 0x0a, 0xd9, 0x04, 0x26, 0xc0, 0x44, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03,
//!         0x00, 0xf0, 0x3c, 0x48, 0x99, 0x20,
//!     ],
//!     1 << 20,
//! )?;
//! assert_eq!((sps.width_mbs, sps.height_mbs), (4, 4));
//! assert_eq!(sps.vui.and_then(|vui| vui.timing).map(|t| t.time_scale), Some(60));
//! # Ok::<(), kodecs_h264::Error>(())
//! ```
/// Mechanical compile-fail guards for the public non-exhaustive enums.
#[cfg(doctest)]
#[doc(hidden)]
mod __non_exhaustive_doctests {
	/// An external caller must include a wildcard when matching [`Error`](crate::Error).
	///
	/// ```compile_fail,E0004
	/// use kodecs_h264::Error;
	///
	/// fn inspect(error: Error) {
	///     match error {
	///         Error::Eof => {},
	///         Error::NoStopBit => {},
	///         Error::Golomb => {},
	///         Error::Range => {},
	///         Error::Budget => {},
	///         Error::Level => {},
	///         Error::Unsupported => {},
	///         Error::Missing => {},
	///         Error::Reference => {},
	///         Error::Incomplete => {},
	///         Error::Order => {},
	///         Error::MaxLevel => {},
	///         Error::NoStartCode => {},
	///         Error::SecondPicture => {},
	///         Error::OutOfMemory => {},
	///     }
	/// }
	/// ```
	pub fn error() {}

	/// The same applies to [`Profile`](crate::Profile).
	///
	/// ```compile_fail,E0004
	/// use kodecs_h264::Profile;
	///
	/// fn inspect(profile: Profile) {
	///     match profile {
	///         Profile::Baseline => {},
	///         Profile::Main => {},
	///         Profile::Extended => {},
	///         Profile::High => {},
	///         Profile::High10 => {},
	///         Profile::High422P => {},
	///         Profile::High444P => {},
	///         Profile::Cavlc444Intra => {},
	///         Profile::ScalableBaseline => {},
	///         Profile::ScalableHigh => {},
	///         Profile::MultiviewHigh => {},
	///         Profile::StereoHigh => {},
	///         Profile::MfcHigh => {},
	///         Profile::MfcDepthHigh => {},
	///         Profile::MultiviewDepthHigh => {},
	///         Profile::EnhancedMultiviewDepthHigh => {},
	///         Profile::Unknown(_) => {},
	///     }
	/// }
	/// ```
	pub fn profile() {}

	/// It also applies to [`Level`](crate::Level).
	///
	/// ```compile_fail,E0004
	/// use kodecs_h264::Level;
	///
	/// fn inspect(level: Level) {
	///     match level {
	///         Level::L1B => {},
	///         Level::L1 => {},
	///         Level::L1_1 => {},
	///         Level::L1_2 => {},
	///         Level::L1_3 => {},
	///         Level::L2 => {},
	///         Level::L2_1 => {},
	///         Level::L2_2 => {},
	///         Level::L3 => {},
	///         Level::L3_1 => {},
	///         Level::L3_2 => {},
	///         Level::L4 => {},
	///         Level::L4_1 => {},
	///         Level::L4_2 => {},
	///         Level::L5 => {},
	///         Level::L5_1 => {},
	///         Level::L5_2 => {},
	///         Level::L6 => {},
	///         Level::L6_1 => {},
	///         Level::L6_2 => {},
	///         Level::Unknown(_) => {},
	///     }
	/// }
	/// ```
	pub fn level() {}

	/// And to [`NaluType`](crate::NaluType).
	///
	/// ```compile_fail,E0004
	/// use kodecs_h264::NaluType;
	///
	/// fn inspect(kind: NaluType) {
	///     match kind {
	///         NaluType::Slice => {},
	///         NaluType::SliceDpa => {},
	///         NaluType::SliceDpb => {},
	///         NaluType::SliceDpc => {},
	///         NaluType::SliceIdr => {},
	///         NaluType::Sei => {},
	///         NaluType::Sps => {},
	///         NaluType::Pps => {},
	///         NaluType::AuDelimiter => {},
	///         NaluType::SeqEnd => {},
	///         NaluType::StreamEnd => {},
	///         NaluType::FillerData => {},
	///         NaluType::SpsExt => {},
	///         NaluType::PrefixUnit => {},
	///         NaluType::SubsetSps => {},
	///         NaluType::DepthSps => {},
	///         NaluType::SliceAux => {},
	///         NaluType::SliceExt => {},
	///         NaluType::SliceDepth => {},
	///         NaluType::Reserved(_) => {},
	///         NaluType::Unspecified(_) => {},
	///     }
	/// }
	/// ```
	pub fn nalu_type() {}
}

// The generated runtime and its unsafe code stay private. Only safe wrappers call them.
include!(concat!(env!("OUT_DIR"), "/modules.rs"));

// mir2rs stores these handles in UnsafeCell. Shared methods only read the
// recorded bins and bits, coding state, slice position or parameter sets. Updates need exclusive access.
impl std::panic::RefUnwindSafe for api::Cursor {}
impl std::panic::RefUnwindSafe for api::RowBins {}
impl std::panic::RefUnwindSafe for api::RowBits {}
impl std::panic::RefUnwindSafe for api::State {}
impl std::panic::RefUnwindSafe for api::Unescaper {}
impl std::panic::RefUnwindSafe for api::Writer {}
impl std::panic::RefUnwindSafe for api::Parser {}

// The generated dispatch macro calls crate::simd::choice::has_avx2().
mod simd {
	pub use crate::simd_runtime::*;

	// A late CPU probe in mir2rs can overwrite a forced SSE2 choice (kixel-ai/snek#653).
	// Tests keep the override separate and ask the runtime for CPU support just once.
	#[cfg(all(feature = "decode", any(test, fuzzing, feature = "internals")))]
	pub(crate) mod choice {
		use std::sync::LazyLock;
		use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

		static AVAILABLE: LazyLock<bool> = LazyLock::new(|| crate::simd_runtime::allow_avx2(true));
		static ALLOWED: AtomicBool = AtomicBool::new(true);

		#[inline]
		pub fn has_avx2() -> bool {
			ALLOWED.load(Relaxed) && *AVAILABLE
		}

		pub fn allow_avx2(allowed: bool) -> bool {
			ALLOWED.store(allowed, Relaxed);
			has_avx2()
		}
	}
}

#[cfg(all(doctest, feature = "encode"))]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

#[cfg(feature = "decode")]
#[cfg_attr(docsrs, doc(cfg(feature = "decode")))]
pub mod decode;
#[cfg(feature = "dpb")]
#[cfg_attr(docsrs, doc(cfg(feature = "dpb")))]
pub mod dpb;
#[cfg(feature = "encode")]
#[cfg_attr(docsrs, doc(cfg(feature = "encode")))]
pub mod encode;
#[cfg(all(any(test, fuzzing), feature = "decode"))]
#[doc(hidden)]
pub mod fuzz;
#[cfg(feature = "internals")]
#[doc(hidden)]
pub mod internals;
#[cfg(test)]
mod rng;
mod syntax;

#[cfg(feature = "decode")]
#[cfg_attr(docsrs, doc(cfg(feature = "decode")))]
pub use decode::{Decoder, Decoding, Picture, PlaneRef, Yuv420};
#[cfg(feature = "encode")]
#[cfg_attr(docsrs, doc(cfg(feature = "encode")))]
pub use encode::Encoder;
pub use syntax::*;

#[cfg(test)]
mod tests {
	use super::*;

	/// The streams under `tests/data`: from libx264 and openh264, and the headers of a 1080i
	/// broadcast capture, `kyrion_1080i_headers.h264`, whose slices keep 40 bytes each.
	pub(crate) const FIXTURES: [&str; 14] = [
		"bframes_64x64_pattern_30f.h264",
		"gray_64x64_4f.h264",
		"high10_64x64_6f.h264",
		"high422_interlaced_64x64_6f.h264",
		"high444_cqm_64x64_6f.h264",
		"high444_lossless_64x64_2f.h264",
		"idr_64x64_blue_2f.h264",
		"kyrion_1080i_headers.h264",
		"main_64x64_yellow_5f.h264",
		"main_poc0_64x64_pattern_5f.h264",
		"mbaff_64x64_8f.h264",
		"overlevel_512x16_4f.h264",
		"seq_100x66_pattern_5f.h264",
		"seq_64x64_pattern_5f.h264",
	];

	/// Every NAL unit of every fixture parses, slices against the parameter sets before them.
	#[test]
	fn fixtures_parse() {
		for name in FIXTURES {
			let data = std::fs::read(
				std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
					.join("tests/data")
					.join(name),
			)
			.unwrap();
			let mut parser = Parser::new(1 << 20);
			let mut stream = &data[..];
			let mut slices = 0;
			while let Some(unit) = parser.next(&mut stream).unwrap() {
				slices += usize::from(matches!(unit, Unit::Slice { .. }));
			}
			assert!(slices > 0, "{name} holds slices");
		}
	}

	#[test]
	fn auto_traits() {
		fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
		check::<Parser>();
		check::<BitReader<'_>>();
		check::<PictureId>();
		check::<PocUpdate>();
		check::<PocTracker>();
		#[cfg(feature = "decode")]
		{
			fn check_ref<T: Send + Sync + std::panic::RefUnwindSafe>() {}
			check::<Decoder>();
			// Decoding borrows the decoder mutably, so only a shared reference can cross an unwind.
			check_ref::<Decoding<'_>>();
		}
		#[cfg(feature = "encode")]
		check::<Encoder>();
	}
}
