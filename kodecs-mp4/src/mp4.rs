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
use crate::{
	Error, FourCC, Fragment, Result, SampleEntry, api,
	boxes::{id, required, siblings},
	inspect::entries,
};
use std::{collections::BTreeMap, ops::Range};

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
		let mut indexer = Indexer::new(len);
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Sample {
	/// Where the sample starts in the file.
	pub offset: u64,
	/// Nonzero size in bytes.
	pub size: u32,
	/// When the sample presents.
	pub pts: u64,
	/// When the sample decodes, which is negative for one that decodes ahead of the edit's start. It
	/// is after [`pts`](Self::pts) where the file's composition offset is negative.
	pub dts: i64,
	/// How long the sample lasts, or zero if the file does not say.
	pub duration: u32,
	/// Whether a decoder can start here, which holds for every audio sample.
	pub keyframe: bool,
}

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
/// media. A `moov` after the media costs a seek. The caller holds each range, so check its length
/// first to limit how much metadata to accept. After a failed [Self::push], [Self::next_range]
/// returns `None` and further pushes and [Self::finish] return [Error::State].
///
/// ```
/// use kodecs_mp4::mp4::{Index, Indexer};
/// use std::io::{Read, Seek, SeekFrom};
///
/// fn index(file: &mut (impl Read + Seek)) -> Result<Index, Box<dyn std::error::Error>> {
///     let mut indexer = Indexer::new(file.seek(SeekFrom::End(0))?);
///     while let Some(range) = indexer.next_range() {
///         let size = range.end - range.start;
///         if size > 128 << 20 {
///             return Err("too much metadata".into());
///         }
///         let mut data = vec![0; usize::try_from(size)?];
///         file.seek(SeekFrom::Start(range.start))?;
///         file.read_exact(&mut data)?;
///         indexer.push(&data)?;
///     }
///     Ok(indexer.finish()?)
/// }
/// ```
pub struct Indexer {
	len: u64,
	step: Step,
	movie: Option<Range<u64>>,
	fragments: Vec<Range<u64>>,
	media: Vec<api::Span>,
	/// How many more samples the tracks may list.
	budget: api::Budget,
	tracks: Vec<(Track, api::Timeline)>,
	by_id: BTreeMap<u32, Known>,
	skipped: Vec<Skipped>,
}

impl core::fmt::Debug for Indexer {
	fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
		f.debug_struct("Indexer")
			.field("len", &self.len)
			.field("step", &self.step)
			.finish_non_exhaustive()
	}
}

/// What the next range holds.
#[derive(Clone, Copy, Debug)]
enum Step {
	/// The header of the box that starts here, or the few bytes after the last box.
	Header(u64),
	Movie,
	/// The fragment of this number, or nothing after the last one.
	Fragment(usize),
	/// An error ended the index.
	Failed,
}

impl Step {
	/// The box after the one that ends here, or the movie once the file ends.
	fn after(end: u64, len: u64) -> Self {
		if end < len { Self::Header(end) } else { Self::Movie }
	}
}

/// What the `moov` says of a track ID.
#[derive(Default)]
struct Known {
	defaults: Option<api::Defaults>,
	is_declared: bool,
	/// The place in `tracks`, unless the track is left out.
	index: Option<usize>,
}

impl Indexer {
	/// Start on a file of `len` bytes.
	pub fn new(len: u64) -> Self {
		Self {
			len,
			step: Step::after(0, len),
			movie: None,
			fragments: Vec::new(),
			media: Vec::new(),
			budget: api::Budget::new(len),
			tracks: Vec::new(),
			by_id: BTreeMap::new(),
			skipped: Vec::new(),
		}
	}

	/// The bytes of the file to [`push`](Self::push) next, which is never an empty range, or `None` when it is time to
	/// [`finish`](Self::finish) or a push failed.
	pub fn next_range(&self) -> Option<Range<u64>> {
		match self.step {
			Step::Header(at) => Some(at..self.len.min(at.saturating_add(16))),
			Step::Movie => self.movie.clone(),
			Step::Fragment(number) => self.fragments.get(number).cloned(),
			Step::Failed => None,
		}
	}

	/// Take the bytes of [`next_range`](Self::next_range), all of them. An error ends the index.
	pub fn push(&mut self, data: &[u8]) -> Result<()> {
		let range = self.next_range().unwrap_or_default();
		self.step = match core::mem::replace(&mut self.step, Step::Failed) {
			Step::Failed => return Err(Error::State),
			_ if u64::try_from(data.len()).ok() != range.end.checked_sub(range.start) => return Err(Error::Eof),
			Step::Header(at) => self.header(at, data)?,
			Step::Movie => {
				self.movie(data)?;
				Step::Fragment(0)
			}
			Step::Fragment(number) => {
				self.fragment(range.start, data)?;
				Step::Fragment(number.saturating_add(1))
			}
		};
		Ok(())
	}

	/// The index, or [Error::Eof] if a requested range is still outstanding.
	pub fn finish(self) -> Result<Index> {
		if matches!(self.step, Step::Failed) {
			return Err(Error::State);
		}
		if self.next_range().is_some() {
			return Err(Error::Eof);
		}
		if self.movie.is_none() {
			return Err(Error::Missing(FourCC::new(*b"moov")));
		}
		let tracks = self.tracks.into_iter().map(|(track, timeline)| Track {
			samples: timeline
				.finish()
				.into_iter()
				.map(|sample| Sample {
					offset: sample.offset,
					size: sample.size,
					pts: sample.pts,
					dts: sample.dts,
					duration: sample.duration,
					keyframe: sample.sync,
				})
				.collect(),
			..track
		});
		Ok(Index {
			tracks: tracks.collect(),
			skipped: self.skipped,
		})
	}

	fn header(&mut self, at: u64, data: &[u8]) -> Result<Step> {
		let Some(top) = api::top(data, at, self.len).map_err(Error::fault)? else {
			return Ok(Step::Movie);
		};
		match &top.kind.to_be_bytes() {
			b"moov" => {
				if self.movie.replace(at..top.end).is_some() {
					return Err(Error::Duplicate(top.kind.into()));
				}
			}
			// Read after the moov, which says what tracks they are for.
			b"moof" => self.fragments.push(at..top.end),
			b"mdat" if top.payload < top.end => self.media.push(api::Span {
				start: top.payload,
				end: top.end,
			}),
			_ => {}
		}
		Ok(Step::after(top.end, self.len))
	}

	fn movie(&mut self, data: &[u8]) -> Result<()> {
		let moov = required(data, None, b"moov")?;
		let parent = id(b"moov");
		let mvhd = required(moov, Some(parent), b"mvhd")?;
		let timescale = api::any_timing(id(b"mvhd"), mvhd).map_err(Error::fault)?.value;
		let mvex = api::unique(moov, Some(parent), id(b"mvex")).map_err(Error::fault)?;
		for child in siblings(mvex.unwrap_or_default(), id(b"mvex"), Some(id(b"trex"))) {
			let defaults = api::defaults(id(b"trex"), child?.body).map_err(Error::fault)?;
			let known = self.by_id.entry(defaults.id).or_default();
			if known.defaults.replace(defaults).is_some() {
				return Err(Error::Invalid(FourCC::new(*b"trex")));
			}
		}
		for child in siblings(moov, parent, Some(id(b"trak"))) {
			self.track(child?.body, timescale)?;
		}
		Ok(())
	}

	fn track(&mut self, data: &[u8], movie_timescale: u32) -> Result<()> {
		let track = api::declare(data, movie_timescale).map_err(Error::fault)?;
		let known = self.by_id.entry(track.id).or_default();
		if core::mem::replace(&mut known.is_declared, true) {
			return Err(Error::Invalid(FourCC::new(*b"tkhd")));
		}
		let edit = match track.edit {
			Ok(edit) => edit,
			Err(reason) => {
				self.skipped.push(Skipped {
					id: track.id,
					handler: track.handler.into(),
					kind: track.kind.map(FourCC::from),
					reason: match reason {
						api::Skip::Handler => Skip::Handler,
						api::Skip::Timescale => Skip::Timescale,
						api::Skip::Descriptions => Skip::Descriptions,
						api::Skip::Codec => Skip::Codec,
						api::Skip::External => Skip::ExternalData,
						api::Skip::EditList => Skip::EditList,
					},
				});
				return Ok(());
			}
		};
		known.index = Some(self.tracks.len());
		let mut timeline = api::Timeline::new(edit, track.handler);
		let media = api::Media {
			len: self.len,
			spans: &self.media,
		};
		timeline
			.list(track.stbl, media, &mut self.budget)
			.map_err(Error::fault)?;
		let track = Track {
			id: track.id,
			timescale: track.timescale,
			handler: track.handler.into(),
			unsupported_edit: edit.partial().map(|partial| match partial {
				api::Partial::NoMedia => UnsupportedEdit::NoMedia,
				api::Partial::Splice => UnsupportedEdit::Splice,
				api::Partial::Rate => UnsupportedEdit::Rate,
				api::Partial::MovieTimescale => UnsupportedEdit::MovieTimescale,
			}),
			samples: Vec::new(),
			entry: track.entry.to_vec(),
			version: track.version,
		};
		self.tracks.push((track, timeline));
		Ok(())
	}

	fn fragment(&mut self, start: u64, data: &[u8]) -> Result<()> {
		let moof = Fragment::parse(data)?.moof;
		let media = api::Media {
			len: self.len,
			spans: &self.media,
		};
		// Without a base offset, the data of a track fragment follows that of the previous one, even
		// one whose track is left out.
		let mut end = start;
		for child in siblings(moof, id(b"moof"), Some(id(b"traf"))) {
			let traf = child?.body;
			let (header, time) = api::fragment_track(traf).map_err(Error::fault)?;
			let base = api::fragment_base(header, start, end);
			let known = self.by_id.get(&header.id);
			let defaults = known.and_then(|known| known.defaults);
			let track = known
				.and_then(|known| known.index)
				.and_then(|index| self.tracks.get_mut(index));
			end = match track {
				Some((_, timeline)) => timeline.fragment(traf, header, time, defaults, base, media, &mut self.budget),
				None => api::fragment_end(traf, header, defaults, base),
			}
			.map_err(Error::fault)?;
		}
		Ok(())
	}
}

mod recording;
pub use recording::{Chapter, Finish, Operation, Repair, Time, Writer};
