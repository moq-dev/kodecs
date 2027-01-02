#![forbid(unsafe_code)]
#![cfg_attr(
	not(test),
	deny(
		clippy::unwrap_used,
		clippy::expect_used,
		clippy::panic,
		clippy::indexing_slicing,
		clippy::arithmetic_side_effects
	)
)]

use crate::api::{Fault, Mismatch};

/// Framing or metadata error. No transport errors are involved.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
	/// The input ends inside a header or metadata field.
	Eof,
	/// An announced box body is incomplete.
	Truncated(FourCC),
	/// Invalid size, version, flags or field.
	Invalid(FourCC),
	/// Required box missing from its parent or segment.
	Missing(FourCC),
	/// A box that must be unique occurred twice.
	Duplicate(FourCC),
	/// A declared metadata body, or all that is kept of a file's boxes, exceeds the configured limit.
	MetadataTooLarge {
		/// Metadata box type.
		kind: FourCC,
		/// Declared body length, excluding the box header, or the total that would have been kept.
		size: u64,
	},
	/// Declared sample count through the track fragment that exceeded the limit.
	TooManyFragmentSamples(u64),
	/// A standalone fragment specifies an absolute file offset.
	AbsoluteBaseDataOffset,
	/// A media sample must contain at least one byte.
	EmptySample,
	/// The next sample's decode time cannot be recovered.
	MissingSampleDuration,
	/// A track's next run starts before its preceding run ends.
	BackwardsDataOffset,
	/// The first sample that runs past a fragment's media payload.
	SampleRangeOutOfBounds {
		/// Byte offset from the beginning of the payload.
		start: u64,
		/// Sample size in bytes.
		size: u32,
		/// Declared payload size in bytes.
		len: u64,
	},
	/// Encoded size is not representable.
	TooLarge(FourCC),
	/// Insufficient space for a buffered metadata write.
	OutputOverflow,
	/// A valid box that this crate does not read, such as `stz2`.
	Unsupported(FourCC),
	/// The sample tables of a track disagree.
	InvalidSampleTable(&'static str),
	/// The tracks declare more samples than the file has bytes, or than the configured limit. This is the count that
	/// exceeded them.
	TooManyFileSamples(u64),
	/// A sample does not lie within one `mdat`.
	SampleOutsideMedia {
		/// Where the sample starts in the file.
		offset: u64,
		/// The sample's size in bytes.
		size: u32,
	},
	/// The data of a fragment starts or ends outside any possible file.
	InvalidDataOffset,
	/// A fragment starts no later than the last sample of its track decodes.
	NonMonotonicDecodeTime {
		/// Track ID.
		track: u32,
		/// When the fragment starts, in media ticks.
		decode_time: i64,
		/// The last decode time before it, in media ticks.
		previous: i64,
	},
	/// A sample time does not fit 64 bits.
	TimeOverflow,
	/// The bounded MP4 output allocation failed.
	OutOfMemory,
	/// The handle was reused after a previous error made it unusable.
	State,
}

/// Result of inspecting or encoding MP4 metadata.
pub type Result<T> = core::result::Result<T, Error>;

impl Error {
	pub(crate) fn fault(value: Fault) -> Self {
		match value {
			Fault::State => Self::State,
			Fault::Truncated => Self::Eof,
			Fault::ShortBody(kind) => Self::Truncated(kind.into()),
			Fault::Invalid(kind) => Self::Invalid(kind.into()),
			Fault::Missing(kind) => Self::Missing(kind.into()),
			Fault::Duplicate(kind) => Self::Duplicate(kind.into()),
			Fault::MetadataLimit(kind, size) => Self::MetadataTooLarge {
				kind: kind.into(),
				size,
			},
			Fault::FragmentLimit(count) => Self::TooManyFragmentSamples(count),
			Fault::AbsoluteBase => Self::AbsoluteBaseDataOffset,
			Fault::EmptySample => Self::EmptySample,
			Fault::MissingDuration => Self::MissingSampleDuration,
			Fault::Backwards => Self::BackwardsDataOffset,
			Fault::Range(start, size, len) => Self::SampleRangeOutOfBounds { start, size, len },
			Fault::TooLarge(kind) => Self::TooLarge(kind.into()),
			Fault::Unsupported(kind) => Self::Unsupported(kind.into()),
			Fault::Table(reason) => Self::InvalidSampleTable(match reason {
				Mismatch::NoChunks => "samples without chunk offsets",
				Mismatch::ChunkOrder => "the sample-to-chunk rows are out of order",
				Mismatch::Description => "samples name a sample description other than the first",
				Mismatch::FewerInChunks => "the chunks hold fewer samples than the sizes list",
				Mismatch::MoreInChunks => "the chunks hold more samples than the sizes list",
				Mismatch::FewerDurations => "the durations list fewer samples than the sizes",
				Mismatch::MoreDurations => "the durations list more samples than the sizes",
				Mismatch::FewerCompositions => "the composition offsets list fewer samples than the sizes",
				Mismatch::SyncOrder => "the sync samples are out of order",
			}),
			Fault::TooManySamples(count) => Self::TooManyFileSamples(count),
			Fault::OutsideMedia(offset, size) => Self::SampleOutsideMedia { offset, size },
			Fault::DataOffset => Self::InvalidDataOffset,
			Fault::Rewind(track, decode_time, previous) => Self::NonMonotonicDecodeTime {
				track,
				decode_time,
				previous,
			},
			Fault::Overflow => Self::TimeOverflow,
			Fault::OutOfMemory => Self::OutOfMemory,
		}
	}
}

impl core::fmt::Display for Error {
	fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
		match self {
			Self::State => f.write_str("MP4 handle is unusable after a previous error"),
			Self::Eof => f.write_str("truncated MP4 field"),
			Self::Truncated(k) => write!(f, "truncated MP4 box {k}"),
			Self::Invalid(k) => write!(f, "invalid MP4 box {k}"),
			Self::Missing(k) => write!(f, "missing MP4 box {k}"),
			Self::Duplicate(k) => write!(f, "duplicate MP4 box {k}"),
			Self::MetadataTooLarge { kind, size } => {
				write!(f, "MP4 box {kind} brings metadata to {size} bytes, over the limit")
			}
			Self::TooManyFragmentSamples(n) => write!(f, "too many samples in MP4 fragment ({n})"),
			Self::AbsoluteBaseDataOffset => f.write_str("absolute base offset in standalone MP4 fragment"),
			Self::EmptySample => f.write_str("empty MP4 sample"),
			Self::MissingSampleDuration => f.write_str("missing MP4 sample duration before another sample"),
			Self::BackwardsDataOffset => f.write_str("backwards MP4 track data offset"),
			Self::SampleRangeOutOfBounds { start, size, len } => {
				write!(
					f,
					"MP4 sample of {size} bytes at offset {start} exceeds {len} bytes of media"
				)
			}
			Self::TooLarge(k) => write!(f, "MP4 box {k} is too large"),
			Self::OutputOverflow => f.write_str("MP4 output length overflow"),
			Self::Unsupported(k) => write!(f, "unsupported MP4 box {k}"),
			Self::InvalidSampleTable(reason) => write!(f, "invalid MP4 sample table: {reason}"),
			Self::TooManyFileSamples(n) => write!(f, "a track declares {n} samples, more than the MP4 file may hold"),
			Self::SampleOutsideMedia { offset, size } => {
				write!(
					f,
					"a sample of {size} bytes at byte {offset} lies outside the MP4 file's media"
				)
			}
			Self::InvalidDataOffset => f.write_str("invalid MP4 fragment data offset"),
			Self::NonMonotonicDecodeTime {
				track,
				decode_time,
				previous,
			} => write!(
				f,
				"track {track}: fragment decode time {decode_time} does not advance past {previous}"
			),
			Self::TimeOverflow => f.write_str("MP4 sample time overflow"),
			Self::OutOfMemory => f.write_str("MP4 output allocation failed"),
		}
	}
}
impl std::error::Error for Error {}

/// A four-byte ISO base media file format type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct FourCC(u32);

impl FourCC {
	/// Constructs a type from its bytes in file order.
	pub const fn new(bytes: [u8; 4]) -> Self {
		Self(u32::from_be_bytes(bytes))
	}

	/// Returns the bytes in file order.
	pub const fn as_bytes(self) -> [u8; 4] {
		self.0.to_be_bytes()
	}
}

impl From<u32> for FourCC {
	fn from(value: u32) -> Self {
		Self(value)
	}
}

impl From<FourCC> for u32 {
	fn from(value: FourCC) -> Self {
		value.0
	}
}

impl core::fmt::Display for FourCC {
	fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
		for byte in self.as_bytes() {
			let ch = if byte.is_ascii_graphic() || byte == b' ' {
				byte as char
			} else {
				'\u{FFFD}'
			};
			core::fmt::Write::write_char(f, ch)?;
		}
		Ok(())
	}
}
