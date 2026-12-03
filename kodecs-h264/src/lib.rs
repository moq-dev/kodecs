#![warn(missing_docs)]

//! H.264 bitstream syntax for progressive 8-bit 4:2:0 streams: NAL units, sequence parameter
//! sets with their VUI and HRD, picture parameter sets, and slice headers, read and written.
//!
//! Section numbers refer to ITU-T H.264 (08/2024). Parsing refuses malformed input, and input
//! beyond its level's limits or the supported scope, with an [`Error`] instead of panicking,
//! since a bitstream is untrusted. [`SpsMetadata`] reads catalog fields from any SPS,
//! interlaced and high bit depth included.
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

#[cfg(any(test, fuzzing))]
#[doc(hidden)]
pub mod fuzz;
mod syntax;

pub use syntax::*;

#[cfg(test)]
mod tests {
	use super::*;

	/// The streams under `tests/data`, from libx264 and openh264.
	pub(crate) const FIXTURES: [&str; 6] = [
		"bframes_64x64_pattern_30f.h264",
		"idr_64x64_blue_2f.h264",
		"main_64x64_yellow_5f.h264",
		"main_poc0_64x64_pattern_5f.h264",
		"seq_100x66_pattern_5f.h264",
		"seq_64x64_pattern_5f.h264",
	];

	/// Every NAL unit of every fixture parses, slices against the parameter sets before them.
	#[test]
	fn fixtures_parse() {
		for name in FIXTURES {
			let data = std::fs::read(format!("{}/tests/data/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap();
			let mut parser = Parser::new(1 << 20);
			let mut stream = &data[..];
			let mut slices = 0;
			while let Some(unit) = parser.next(&mut stream).unwrap() {
				slices += usize::from(matches!(unit, Unit::Slice(_)));
			}
			assert!(slices > 0, "{name} holds slices");
		}
	}
}
