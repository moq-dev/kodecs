//! NAL unit framing (7.3.1 and Annex B).

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

use super::Error;

/// A borrowed NAL unit without its start code or transport padding.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Nalu<'a> {
	/// The reference indication and unit type from the first byte.
	pub header: NaluHeader,
	/// The escaped payload following the header byte.
	pub payload: &'a [u8],
}

/// `nal_unit_type` (Table 7-1).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum NaluType {
	/// A slice of a non-IDR picture.
	Slice,
	/// Slice data partition A.
	SliceDpa,
	/// Slice data partition B.
	SliceDpb,
	/// Slice data partition C.
	SliceDpc,
	/// A slice of an IDR picture.
	SliceIdr,
	/// Supplemental enhancement information.
	Sei,
	/// A sequence parameter set.
	Sps,
	/// A picture parameter set.
	Pps,
	/// An access unit delimiter.
	AuDelimiter,
	/// The end of a sequence.
	SeqEnd,
	/// The end of the stream.
	StreamEnd,
	/// Filler data.
	FillerData,
	/// A sequence parameter set extension.
	SpsExt,
	/// A prefix NAL unit.
	PrefixUnit,
	/// A subset sequence parameter set.
	SubsetSps,
	/// A depth parameter set.
	DepthSps,
	/// A slice of an auxiliary coded picture without partitioning.
	SliceAux,
	/// A coded slice extension.
	SliceExt,
	/// A coded slice extension for a depth view component.
	SliceDepth,
	/// A type the specification reserves: 17, 18, 22, or 23.
	Reserved(u8),
	/// A type the specification leaves unspecified: 0 or 24 to 31.
	Unspecified(u8),
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl NaluType {
	/// The type a NAL unit header's low five bits name; higher bits are ignored.
	pub fn new(nal_unit_type: u8) -> Self {
		match nal_unit_type & 0x1f {
			1 => Self::Slice,
			2 => Self::SliceDpa,
			3 => Self::SliceDpb,
			4 => Self::SliceDpc,
			5 => Self::SliceIdr,
			6 => Self::Sei,
			7 => Self::Sps,
			8 => Self::Pps,
			9 => Self::AuDelimiter,
			10 => Self::SeqEnd,
			11 => Self::StreamEnd,
			12 => Self::FillerData,
			13 => Self::SpsExt,
			14 => Self::PrefixUnit,
			15 => Self::SubsetSps,
			16 => Self::DepthSps,
			19 => Self::SliceAux,
			20 => Self::SliceExt,
			21 => Self::SliceDepth,
			reserved @ (17 | 18 | 22 | 23) => Self::Reserved(reserved),
			unspecified => Self::Unspecified(unspecified),
		}
	}

	/// The `nal_unit_type` value.
	pub fn value(self) -> u8 {
		match self {
			Self::Slice => 1,
			Self::SliceDpa => 2,
			Self::SliceDpb => 3,
			Self::SliceDpc => 4,
			Self::SliceIdr => 5,
			Self::Sei => 6,
			Self::Sps => 7,
			Self::Pps => 8,
			Self::AuDelimiter => 9,
			Self::SeqEnd => 10,
			Self::StreamEnd => 11,
			Self::FillerData => 12,
			Self::SpsExt => 13,
			Self::PrefixUnit => 14,
			Self::SubsetSps => 15,
			Self::DepthSps => 16,
			Self::SliceAux => 19,
			Self::SliceExt => 20,
			Self::SliceDepth => 21,
			Self::Reserved(value) | Self::Unspecified(value) => value,
		}
	}
}

/// The one-byte header of a NAL unit (7.3.1).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NaluHeader {
	/// `nal_ref_idc`: zero when the NAL unit is not used for reference.
	pub ref_idc: u8,
	/// `nal_unit_type`.
	pub type_: NaluType,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl<'a> Nalu<'a> {
	/// Reads a complete NAL unit, trimming trailing transport padding as in Annex B.
	#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r matches Ok(n) ==> n.payload.len() < max_bytes,))]
	pub fn new(nal: &'a [u8], max_bytes: usize) -> Result<Self, Error> {
		if nal.len() > max_bytes {
			return Err(Error::Budget);
		}
		let mut end = nal.len();
		#[cfg_attr(verus_keep_ghost, verus_spec(invariant end <= nal.len(), decreases end,))]
		while end > 0 && nal[end - 1] == 0 {
			end -= 1;
		}
		if end == 0 || nal[0] & 0x80 != 0 {
			return Err(Error::Range);
		}
		let type_ = NaluType::new(nal[0]);
		let ref_idc = (nal[0] >> 5) & 3;
		if ref_idc == 0 && matches!(type_, NaluType::Sps | NaluType::Pps) {
			return Err(Error::Range);
		}
		// end_of_seq_rbsp() and end_of_stream_rbsp() contain no syntax (7.3.2.5-6).
		if matches!(type_, NaluType::SeqEnd | NaluType::StreamEnd) && end != 1 {
			return Err(Error::Range);
		}
		Ok(Self {
			header: NaluHeader { ref_idc, type_ },
			payload: &nal[1..end],
		})
	}

	/// Takes the next Annex B unit whose header parses, skipping empty and malformed ones, so an
	/// error means the stream holds no more. Its bytes except the start code count toward the
	/// budget. A budget error discards the remaining stream.
	#[cfg_attr(verus_keep_ghost, verus_spec(r =>
		ensures final(stream).len() == 0 || final(stream).len() < old(stream).len(),
			r matches Ok(Some(n)) ==> n.payload.len() < max_bytes && 3 + final(stream).len() <= old(stream).len(),
	))]
	pub fn next(stream: &mut &'a [u8], max_bytes: usize) -> Result<Option<Self>, Error> {
		#[cfg_attr(verus_keep_ghost, verus_spec(
			invariant stream.len() <= old(stream).len(),
			decreases stream.len(),
		))]
		loop {
			let Some(unit) = split_annex_b(stream, max_bytes)? else {
				return Ok(None);
			};
			if let Ok(nal) = Self::new(unit, max_bytes) {
				return Ok(Some(nal));
			}
		}
	}
}

/// Splits the next unit off an Annex B stream: the bytes after its start code up to the next
/// start code or the end, less trailing zero bytes. The unit may be empty or open with an
/// invalid header; `Ok(None)` means no start code remains. Its bytes except the start code count
/// toward the budget. A budget error discards the remaining stream.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
	ensures
		r matches Ok(Some(unit)) ==> unit.len() <= max_bytes && 3 + final(stream).len() <= old(stream).len(),
		!(r matches Ok(Some(_))) ==> final(stream).len() == 0,
))]
pub fn split_annex_b<'a>(stream: &mut &'a [u8], max_bytes: usize) -> Result<Option<&'a [u8]>, Error> {
	let bytes = *stream;
	*stream = &[];
	let Some(start) = start_code(bytes, max_bytes)? else {
		return Ok(None);
	};
	let body = &bytes[start + 3..];
	let next = start_code(body, max_bytes - start)?.unwrap_or(body.len());
	*stream = &body[next..];
	let mut end = next;
	#[cfg_attr(verus_keep_ghost, verus_spec(invariant end <= next, next <= body.len(), decreases end,))]
	while end > 0 && body[end - 1] == 0 {
		end -= 1;
	}
	Ok(Some(&body[..end]))
}

/// Searches at most the budget plus three bytes of delimiter lookahead.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
	r matches Ok(Some(i)) ==> i <= max_bytes && i + 3 <= bytes.len(),
	r matches Ok(None) ==> bytes.len() <= max_bytes,
))]
fn start_code(bytes: &[u8], max_bytes: usize) -> Result<Option<usize>, Error> {
	let mut i = 0;
	#[cfg_attr(verus_keep_ghost, verus_spec(
		invariant i <= bytes.len(), i <= max_bytes,
		decreases bytes.len() - i,
	))]
	while bytes.len() - i >= 3 {
		if bytes[i] == 0 && bytes[i + 1] == 0 && bytes[i + 2] == 1 {
			return Ok(Some(i));
		}
		// A start code's first two bytes are zeros, so none starts on or just before another byte.
		let step = if bytes[i + 2] != 0 { 3 } else { 1 };
		if max_bytes - i < step {
			return Err(Error::Budget);
		}
		i += step;
	}
	if bytes.len() > max_bytes {
		return Err(Error::Budget);
	}
	Ok(None)
}
