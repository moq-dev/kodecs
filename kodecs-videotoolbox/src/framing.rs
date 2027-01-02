//! Public ownership and errors around the proven sample and parameter-set core.
use crate::api::{self, Fault, SequenceError, Source};
use crate::{Codec, Error, Range};
use bytes::Bytes;

fn fault(error: Fault) -> Error {
	Error::Bitstream(match error {
		Fault::Header => "invalid NAL header or missing payload",
		Fault::Payload => "missing NAL payload",
		Fault::Partition => "unsupported AVC slice partition",
		Fault::Pps => "invalid PPS ID",
		Fault::Conflict => "conflicting parameter sets",
		Fault::ExpectedSet => "expected a parameter set",
		Fault::Codec => "codec changed",
		Fault::Incomplete => "incomplete parameter sets",
		Fault::AnnexB => "invalid Annex B",
		Fault::StartCode => "expected Annex B",
		Fault::LateSet => "parameter set after picture",
		Fault::TooLong => "NAL length exceeds u32",
		Fault::MixedAccess => "mixed random access and delta slices",
		Fault::MixedPicture => "mixed picture types",
		Fault::Width => "invalid NAL length size",
		Fault::ShortLength => "truncated NAL length",
		Fault::ShortNal => "truncated NAL",
		Fault::InlineSet => "expected out-of-band parameter sets",
		Fault::NoPicture => "no picture in sample",
		Fault::OutOfMemory => return Error::OutOfMemory,
	})
}

fn sequence_error(error: SequenceError) -> Error {
	Error::Bitstream(match error {
		SequenceError::AvcFormat => "expected 8-bit AVC 4:2:0",
		SequenceError::HevcFormat => "expected 8-bit HEVC 4:2:0",
		SequenceError::Depth => "invalid HEVC reorder depth",
		SequenceError::Dpb => "invalid AVC DPB",
		SequenceError::AvcSps => "invalid AVC SPS",
		SequenceError::HevcSps => "invalid HEVC SPS",
		SequenceError::OutOfMemory => return Error::OutOfMemory,
	})
}

/// A single active sequence: one VPS (HEVC only) and SPS, and a PPS for each ID.
pub struct ParameterSets(api::Sets);

impl std::fmt::Debug for ParameterSets {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		let (hevc, sps) = self.0.sequence();
		f.debug_struct("ParameterSets")
			.field("codec", &if hevc { Codec::H265 } else { Codec::H264 })
			.field("sps", &sps)
			.field("ordered", &self.ordered())
			.finish_non_exhaustive()
	}
}

impl PartialEq for ParameterSets {
	fn eq(&self, other: &Self) -> bool {
		self.0.same(&other.0)
	}
}

impl Eq for ParameterSets {}

impl Clone for ParameterSets {
	fn clone(&self) -> Self {
		// Clone has no error channel. All fallible operations use the core directly.
		Self(self.0.duplicate().expect("could not clone parameter sets"))
	}
}

impl ParameterSets {
	/// Empty set for a stream of this codec.
	pub fn new(codec: Codec) -> Self {
		Self(api::Sets::new(codec == Codec::H265))
	}

	/// Read the raw, unprefixed parameter-set NALs from a format description.
	/// It may also list SEI, which each keyframe then repeats.
	pub fn from_nals<'a>(codec: Codec, nals: impl IntoIterator<Item = &'a [u8]>) -> Result<Self, Error> {
		let mut sets = Self::new(codec);
		for nal in nals {
			sets.0.parameter(nal).map_err(fault)?;
		}
		Ok(sets)
	}

	/// Merge the sets present in a later access unit. Returns whether any changed.
	/// A new SPS that arrives with its PPSs replaces every earlier PPS.
	pub fn update(&mut self, newer: Self) -> Result<bool, Error> {
		Ok(self.replace(newer)?.is_some())
	}

	pub(crate) fn replace(&mut self, newer: Self) -> Result<Option<Self>, Error> {
		Ok(self.0.update(newer.0).map_err(fault)?.map(Self))
	}

	/// Complete SPS and PPSs in ID order, preceded by VPS for HEVC.
	pub fn ordered(&self) -> Result<Vec<&[u8]>, Error> {
		self.0.ordered().map_err(fault)
	}

	/// Read the maximum presentation reorder depth and video signal range from the SPS.
	/// As specified by AVC and HEVC, a missing full-range flag defaults to video range.
	pub fn sequence(&self) -> Result<(usize, Range), Error> {
		self.describe(false)?.ok_or(Error::Bitstream("missing SPS"))
	}

	/// Adapt the shared AVC parser and its Rust-only DPB limits. Never
	/// reinterpret a parser allocation failure as recoverable VUI damage.
	pub(crate) fn describe(&self, low_delay: bool) -> Result<Option<(usize, Range)>, Error> {
		let (hevc, raw) = self.0.sequence();
		if raw.is_empty() {
			return Ok(None);
		}
		let (depth, full) = if hevc {
			api::hevc_sequence(raw, low_delay)
		} else {
			use kodecs_h264::{Error as Avc, Sps, SpsMetadata, dpb::Limits};
			let (source, format, full) = match Sps::parse(raw, raw.len()) {
				Ok(s) => {
					let reorder = Limits::new(&s).ok().map(|limits| limits.reorder());
					let full = s.vui.and_then(|v| v.video_signal).is_some_and(|v| v.full_range);
					(
						Source::Avc(reorder),
						[s.chroma_format_idc, s.bit_depth_luma, s.bit_depth_chroma],
						Some(full),
					)
				}
				Err(Avc::OutOfMemory) => return Err(Error::OutOfMemory),
				Err(_) => {
					let s = SpsMetadata::parse(raw, raw.len()).map_err(|e| match e {
						Avc::OutOfMemory => Error::OutOfMemory,
						_ => Error::Bitstream("invalid AVC SPS"),
					})?;
					(
						Source::AvcMetadata,
						[s.chroma_format_idc, s.bit_depth_luma, s.bit_depth_chroma],
						s.vui.ok().map(|_| false),
					)
				}
			};
			api::admit(source, format, full, low_delay)
		}
		.map_err(sequence_error)?;
		Ok(Some((depth, if full { Range::Full } else { Range::Video })))
	}
}

/// An Annex B access unit split into the two inputs to Core Media.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct AccessUnit {
	/// Parameter sets carried inline, possibly incomplete.
	pub parameters: ParameterSets,
	/// Other NALs with four-byte big-endian lengths, including SEI and delimiters.
	pub sample: Vec<u8>,
	/// True for an AVC IDR or HEVC random access picture.
	pub keyframe: bool,
	/// False on a headers-only submission.
	pub has_picture: bool,
	pub(crate) picture: api::Picture,
}

impl AccessUnit {
	/// Accept three- and four-byte start codes, leading zeros and trailing padding.
	pub fn parse(codec: Codec, input: &[u8]) -> Result<Self, Error> {
		let (sets, sample, picture) = api::parse(codec == Codec::H265, input).map_err(fault)?;
		Ok(Self {
			parameters: ParameterSets(sets),
			sample,
			keyframe: picture.keyframe,
			has_picture: picture.present,
			picture,
		})
	}
}

/// One encoded Annex B picture. Keyframes include the format's parameter sets.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct EncodedFrame {
	/// The timestamp the frame was submitted with.
	pub timestamp: u64,
	/// NALs with four-byte start codes.
	pub payload: Bytes,
	/// Contains an IDR (AVC) or random access picture (HEVC).
	pub keyframe: bool,
}

impl EncodedFrame {
	/// Convert an AVCC/HVCC sample with 1-, 2- or 4-byte lengths. Reject the
	/// whole sample if even the last length or NAL is incomplete.
	pub fn from_sample(
		parameters: &ParameterSets,
		sample: &[u8],
		length_size: usize,
		timestamp: u64,
	) -> Result<Self, Error> {
		let (payload, keyframe) = annex_b(parameters, sample, length_size)?;
		Ok(Self {
			timestamp,
			payload,
			keyframe,
		})
	}
}

pub(crate) fn annex_b(parameters: &ParameterSets, sample: &[u8], length_size: usize) -> Result<(Bytes, bool), Error> {
	let (data, keyframe) = api::annex_b(&parameters.0, sample, length_size).map_err(fault)?;
	Ok((data.into(), keyframe))
}
