//! Regular MP4 files: where each sample lies, and when it decodes and presents.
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
use crate::{Error, FourCC, Result, SampleEntry, api, fmp4::Limits, inspect::entries};
use std::ops::Range;

/// The samples of an MP4 file, plain or fragmented.
///
/// Every sample lies within one `mdat`, and all tracks together list at most one sample per byte
/// of the file, so the index grows linearly with the file whatever its tables declare.
///
/// Build one from a file in memory with [`parse`](Self::parse), or with an [`Indexer`] from only
/// the bytes that describe the media.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Index {
	/// The audio and video tracks in file order.
	pub tracks: Vec<Track>,
	/// The tracks left out in file order, each with why.
	pub skipped: Vec<Skipped>,
}

impl Index {
	/// Index a whole file in memory.
	pub fn parse(file: &[u8]) -> Result<Self> {
		let len = u64::try_from(file.len()).map_err(|_| Error::TimeOverflow)?;
		// What is kept grows linearly with the file, which the caller already holds.
		let mut indexer = Indexer::with_limits(
			len,
			Limits {
				metadata: usize::MAX,
				samples: u64::MAX,
				media: u64::MAX,
			},
		);
		while let Some(range) = indexer.next_range() {
			let bytes = |at| usize::try_from(at).map_err(|_| Error::Eof);
			let data = file.get(bytes(range.start)?..bytes(range.end)?).ok_or(Error::Eof)?;
			indexer.push(data)?;
		}
		indexer.finish()
	}
}

/// One audio or video track.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Track {
	/// Nonzero track ID, which is unique in the file.
	pub id: u32,
	/// Media ticks per second, which the samples' times count.
	pub timescale: u32,
	/// Handler type, `vide` or `soun`.
	pub handler: FourCC,
	/// What the samples' times leave out of the track's edit list, if anything. The media then
	/// plays whole from the start of its first media edit.
	pub unsupported_edit: Option<UnsupportedEdit>,
	/// The samples that the edit list presents, in decode order.
	pub samples: Vec<Sample>,
	entry: Vec<u8>,
	version: u8,
}

impl Track {
	/// The track's only sample description, with its codec configuration.
	pub fn entry(&self) -> Result<SampleEntry<'_>> {
		entries(&self.entry, self.version)
			.next()
			.ok_or(Error::Invalid(FourCC::new(*b"stsd")))?
	}
}

/// One sample: where it lies in the file, and when it decodes and presents.
///
/// Times count the track's [`timescale`](Track::timescale), after its edit list. The edit's start
/// presents at zero, or later by the leading empty edits.
///
/// - The first sample is the first keyframe at or after the edit's start. If another picture
///   presents before that one, it is the latest keyframe before the start, and the samples before
///   the start present at the start, so a decoder has what the first pictures reference. More than
///   1024 of those are dropped, and the next keyframe opens the presentation.
/// - Samples are taken in decode order for that. So an edit that starts among the leading pictures of
///   an open GOP opens at that GOP's keyframe, and lists those pictures although they reference
///   earlier ones.
/// - A picture that presents at or after the edit's end is kept if one that decodes later presents
///   before the end, since that may reference it.
/// - Empty samples are left out, as are leading pictures that present before both the edit's start
///   and the keyframe that opens the presentation.
/// - An Opus track keeps the samples that the pre-skip of its `dOps` covers, since a decoder
///   configured from that trims them itself.
pub use api::Sample;

/// A track that an [`Index`] leaves out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Skipped {
	/// Nonzero track ID.
	pub id: u32,
	/// Handler type, such as `text` or `tmcd`.
	pub handler: FourCC,
	/// Sample format of the first sample description, if there is one.
	pub kind: Option<FourCC>,
	/// Why the track is left out.
	pub reason: Skip,
}

/// Why an [`Index`] leaves out a track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Skip {
	/// It is neither audio nor video.
	Handler,
	/// Its media has no timescale.
	Timescale,
	/// It has several sample descriptions, or none.
	Descriptions,
	/// Its [`kind`](Skipped::kind) is not one of `avc1`, `avc3`, `hev1`, `hvc1`, `av01`, `vp08`, `vp09`,
	/// `mp4a`, `Opus` and `fLaC`. The sample tables of others, such as old QuickTime sound, may not
	/// count bytes.
	Codec,
	/// Its media lies in another file.
	ExternalData,
	/// A time in its edit list does not fit 64 bits.
	EditList,
}

impl core::fmt::Display for Skip {
	fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
		f.write_str(match self {
			Self::Handler => "neither audio nor video",
			Self::Timescale => "the media has no timescale",
			Self::Descriptions => "not exactly one sample description",
			Self::Codec => "unknown sample format",
			Self::ExternalData => "the media lies in another file",
			Self::EditList => "an edit list time overflows",
		})
	}
}

/// What one shift of a track's samples can't express of its edit list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum UnsupportedEdit {
	/// No edit presents media.
	NoMedia,
	/// Another edit follows the media edit.
	Splice,
	/// The media rate is not 1.
	Rate,
	/// An empty edit counts the ticks of a movie without a timescale.
	MovieTimescale,
}

impl core::fmt::Display for UnsupportedEdit {
	fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
		f.write_str(match self {
			Self::NoMedia => "no edit presents media",
			Self::Splice => "an edit follows the media edit",
			Self::Rate => "the media rate is not 1",
			Self::MovieTimescale => "the movie timescale is zero",
		})
	}
}

/// Builds an [`Index`] without I/O, by asking for one byte range of the file at a time.
///
/// It reads the headers of the file's boxes, then the whole `moov`, then each `moof`, and never the
/// media. A `moov` after the media costs a seek. The caller holds each range, and [`Limits`] bound
/// both its length and what is kept of the file. After a failed [Self::push], [Self::next_range]
/// returns `None` and further pushes and [Self::finish] return [Error::State].
///
/// ```
/// use kodecs_mp4::mp4::{Index, Indexer};
/// use std::io::{Read, Seek, SeekFrom};
///
/// fn index(file: &mut (impl Read + Seek)) -> Result<Index, Box<dyn std::error::Error>> {
///     let mut indexer = Indexer::new(file.seek(SeekFrom::End(0))?);
///     while let Some(range) = indexer.next_range() {
///         let mut data = vec![0; usize::try_from(range.end - range.start)?];
///         file.seek(SeekFrom::Start(range.start))?;
///         file.read_exact(&mut data)?;
///         indexer.push(&data)?;
///     }
///     Ok(indexer.finish()?)
/// }
/// ```
pub struct Indexer(api::FileIndex);

impl core::fmt::Debug for Indexer {
	fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
		f.debug_struct("Indexer")
			.field("next_range", &self.next_range())
			.finish_non_exhaustive()
	}
}

impl Indexer {
	/// Start on a file of `len` bytes, with up to 128 MiB of metadata and one sample for each byte.
	///
	/// That is room for the places of 4 million fragments and their media. Use
	/// [`with_limits`](Self::with_limits) to accept more, or less from an untrusted file.
	pub fn new(len: u64) -> Self {
		Self::with_limits(
			len,
			Limits {
				metadata: 128 << 20,
				samples: u64::MAX,
				media: u64::MAX,
			},
		)
	}

	/// Start on a file of `len` bytes with explicit limits.
	///
	/// `metadata` bounds the body of the `moov` and of each `moof`, and separately the bytes kept of
	/// all the file's fragments, `mdat` boxes and tracks, other than samples. `samples` bounds those
	/// of all tracks together, which are never more than the file has bytes. `media` bounds the body
	/// of each `mdat`.
	pub fn with_limits(len: u64, limits: Limits) -> Self {
		Self(api::FileIndex::new(len, limits.into()))
	}

	/// The bytes of the file to [`push`](Self::push) next, which is never an empty range, or `None` when it is time to
	/// [`finish`](Self::finish) or a push failed.
	pub fn next_range(&self) -> Option<Range<u64>> {
		self.0.range().map(|span| span.start..span.end)
	}

	/// Take the bytes of [`next_range`](Self::next_range), all of them. An error ends the index.
	pub fn push(&mut self, data: &[u8]) -> Result<()> {
		self.0.push(data).map_err(Error::fault)
	}

	/// The index, or [Error::Eof] if a requested range is still outstanding.
	pub fn finish(mut self) -> Result<Index> {
		let (kept, omitted) = self.0.counts().map_err(Error::fault)?;
		let mut tracks = Vec::new();
		let mut skipped = Vec::new();
		tracks.try_reserve_exact(kept).map_err(|_| Error::OutOfMemory)?;
		skipped.try_reserve_exact(omitted).map_err(|_| Error::OutOfMemory)?;
		for _ in 0..kept {
			let (track, samples) = self.0.take_track().map_err(Error::fault)?;
			tracks.push(Track {
				id: track.id,
				timescale: track.timescale,
				handler: track.handler.into(),
				version: track.version,
				entry: track.entry,
				samples,
				unsupported_edit: track.partial.map(|partial| match partial {
					api::Partial::NoMedia => UnsupportedEdit::NoMedia,
					api::Partial::Splice => UnsupportedEdit::Splice,
					api::Partial::Rate => UnsupportedEdit::Rate,
					api::Partial::MovieTimescale => UnsupportedEdit::MovieTimescale,
				}),
			});
		}
		for _ in 0..omitted {
			let track = self.0.take_skipped().map_err(Error::fault)?;
			skipped.push(Skipped {
				id: track.id,
				handler: track.handler.into(),
				kind: track.kind.map(FourCC::from),
				reason: match track.reason {
					api::Skip::Handler => Skip::Handler,
					api::Skip::Timescale => Skip::Timescale,
					api::Skip::Descriptions => Skip::Descriptions,
					api::Skip::Codec => Skip::Codec,
					api::Skip::External => Skip::ExternalData,
					api::Skip::EditList => Skip::EditList,
				},
			});
		}
		tracks.reverse();
		skipped.reverse();
		Ok(Index { tracks, skipped })
	}
}

mod recording;
pub use recording::{Chapter, Finish, Operation, Repair, Time, Writer};
