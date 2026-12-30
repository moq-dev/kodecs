//! Public NAL framing backed by the proven native Rattle implementation.

pub use crate::api::{NaluHeader, NaluType};

use super::bits::Error;

/// A borrowed NAL unit without its Annex B start code or transport padding.
///
/// ```compile_fail,E0639
/// use kodecs_h264::{Nalu, NaluHeader, NaluType};
///
/// let _ = Nalu {
///     header: NaluHeader { ref_idc: 0, type_: NaluType::Slice },
///     payload: &[],
///     raw: &[],
/// };
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Nalu<'a> {
	/// The reference indication and unit type from the first byte.
	pub header: NaluHeader,
	/// The escaped payload following the header byte.
	pub payload: &'a [u8],
	/// The whole unit, including the header byte.
	pub raw: &'a [u8],
}

impl<'a> Nalu<'a> {
	fn from_api(nal: crate::api::Nalu<'a>) -> Self {
		Self {
			header: nal.header,
			payload: nal.payload,
			raw: nal.raw,
		}
	}

	/// Reads a complete NAL unit, trimming trailing transport padding as in Annex B.
	pub fn new(nal: &'a [u8], max_bytes: usize) -> Result<Self, Error> {
		crate::api::Nalu::new(nal, max_bytes).map(Self::from_api)
	}

	/// Takes the next valid NAL unit from an Annex B stream, skipping empty and malformed units.
	pub fn next(stream: &mut &'a [u8], max_bytes: usize) -> Result<Option<Self>, Error> {
		loop {
			let Some(raw) = split_annex_b(stream, max_bytes)? else {
				return Ok(None);
			};
			if let Ok(nal) = Self::new(raw, max_bytes) {
				return Ok(Some(nal));
			}
		}
	}
}

/// Splits the next Annex B unit, preserving the crate's long-standing streaming API.
///
/// The Rattle core returns both the unit and the remaining stream in one value. This thin shell
/// updates the caller's slice after the core has proved the bounds and framing checks.
pub fn split_annex_b<'a>(stream: &mut &'a [u8], max_bytes: usize) -> Result<Option<&'a [u8]>, Error> {
	let bytes = *stream;
	match crate::api::split_annex_b(bytes, max_bytes) {
		Ok(Some((unit, rest))) => {
			*stream = rest;
			Ok(Some(unit))
		}
		Ok(None) => {
			*stream = &[];
			Ok(None)
		}
		Err(error) => {
			*stream = &[];
			Err(error)
		}
	}
}
