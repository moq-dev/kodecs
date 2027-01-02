//! Sans-I/O adapters for recording and repair.
use crate::{Error, Result, api, fmp4::Limits};
use std::{num::NonZeroU64, ops::Range};

/// A point on the same clock as fragment timestamps, in its own units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Time {
	/// Ticks from the clock origin.
	pub ticks: u64,
	/// Ticks per second.
	pub scale: NonZeroU64,
}

impl From<Time> for api::Moment {
	fn from(t: Time) -> Self {
		Self {
			ticks: t.ticks,
			scale: t.scale.get(),
		}
	}
}

/// A chapter on the original recording clock, before edits.
#[derive(Clone, Copy, Debug)]
pub struct Chapter<'a> {
	/// Start time, possibly in different units from the media.
	pub time: Time,
	/// UTF-8 title, up to 255 bytes for a chapter that survives trimming.
	pub title: &'a str,
}

fn marks<'a>(chapters: &[Chapter<'a>]) -> Result<Vec<api::Mark<'a>>> {
	let mut marks = Vec::new();
	marks
		.try_reserve_exact(chapters.len())
		.map_err(|_| Error::OutOfMemory)?;
	marks.extend(chapters.iter().map(|c| api::Mark {
		time: c.time.into(),
		title: c.title.as_bytes(),
	}));
	Ok(marks)
}

/// Records fragments as a playable, growing file and finishes it as a regular MP4.
///
/// Only sample metadata and track descriptions are retained. Use one writer per
/// file. Discard the writer after a fragment error or a failed append to the
/// file. After a [Self::fragment] error, further calls return [Error::State].
/// [Repair] can recover up to the last complete fragment. You can
/// correct a rejected chapter list and retry [Self::finish].
pub struct Writer(api::Recording);

impl Writer {
	/// Start with an `ftyp` and fragmented `moov`, returning the writer and the
	/// header to write at byte zero. Use one self-contained sample entry per track.
	/// Only clear media is supported. Encrypted sample entries, protection
	/// headers and sample auxiliary information cannot be reindexed.
	/// The final timeline comes from fragment timestamps and Opus pre-skip.
	/// Track edits in the fragmented init are replaced. An optional half-open
	/// presentation window trims playback at finish and
	/// survives repair. The growing file still contains all the media.
	#[must_use = "write the returned header at byte zero"]
	pub fn new(init: &[u8], limits: Limits, window: Option<Range<Time>>) -> Result<(Self, Vec<u8>)> {
		let window = window.map(|w| api::Window {
			start: w.start.into(),
			end: w.end.into(),
		});
		let (recording, header) = api::Recording::start(init, limits.into(), window).map_err(Error::fault)?;
		Ok((Self(recording), header))
	}

	/// Index one `moof` followed by the header of a finite `mdat`. A complete
	/// fragment is also accepted. Append the returned prefix, then the original
	/// fragment (including exactly the announced payload) to the file.
	///
	/// Runs need explicit moof-relative offsets and a base decode time. For late
	/// or updated tracks, pass their fragmented `moov` boxes in `updates`, otherwise
	/// pass `&[]`. The latest description applies to the track's entire recording.
	/// The updates of one fragment share the metadata limit.
	#[must_use = "append the returned prefix before the original fragment"]
	pub fn fragment(&mut self, fragment: &[u8], updates: &[u8]) -> Result<Vec<u8>> {
		self.0.append(fragment, updates).map_err(Error::fault)
	}

	/// Build the final writes. Chapters outside the movie or window are dropped.
	/// At a shared start the last title wins. Up to 255 chapters may remain.
	pub fn finish(&self, chapters: &[Chapter<'_>]) -> Result<Finish> {
		self.0.finish(marks(chapters)?).map(Finish).map_err(Error::fault)
	}
}

/// Rebuilds a [Writer] finish from a seekable file, skipping media payloads.
///
/// Supply exactly each requested range from one stable snapshot. A failed
/// push ends recovery. Subsequent pushes and [Self::finish] return [Error::State].
/// Rejected replacement chapters can be corrected and retried.
/// A complete chapter trailer is kept only if the text,
/// references and sample tables match the recovered recording byte for byte.
pub struct Repair(api::Recovery);

impl Repair {
	/// Begin with the file length and the writer's metadata and fragment limits.
	pub fn new(len: u64, limits: Limits) -> Self {
		Self(api::Recovery::new(len, limits.into()))
	}

	/// Next range to read, or `None` once ready to finish or after a failed push.
	pub fn next_range(&self) -> Option<Range<u64>> {
		self.0.range().map(|(start, end)| start..end)
	}

	/// Supply all bytes of [Self::next_range]. An error ends recovery.
	pub fn push(&mut self, bytes: &[u8]) -> Result<()> {
		self.0.push(bytes).map_err(Error::fault)
	}

	/// Return the necessary writes, or `None` if already finished. Pass an empty
	/// slice to keep verified chapters, or supply replacements.
	pub fn finish(&self, chapters: &[Chapter<'_>]) -> Result<Option<Finish>> {
		self.0
			.finish(marks(chapters)?)
			.map(|it| it.map(Finish))
			.map_err(Error::fault)
	}
}

/// One ordered operation on the file being finished.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Operation<'a> {
	/// Truncate to this length in bytes.
	Truncate(u64),
	/// Write all the bytes at the given absolute file offset.
	Write(u64, &'a [u8]),
	/// Make all preceding changes durable before proceeding.
	Sync,
}

/// A complete plan to turn a growing or interrupted recording into a regular MP4.
#[derive(Clone, Debug)]
#[must_use = "apply the operations in order to finish the recording"]
pub struct Finish(api::Finish);

impl Finish {
	/// Apply all operations in order, stopping on the first I/O error.
	///
	/// Restore the fragmented header before replacing a damaged trailer. Make
	/// both the new trailer and the extended size durable before changing the
	/// reserved `free` box into an `mdat`. The final write hides the old index.
	pub fn operations(&self) -> impl Iterator<Item = Operation<'_>> {
		let p = &self.0;
		let (kind, size) = p.mdat.split_at(8);
		api::operations(p.reopen, p.kept, p.reserved, p.offset, &p.tail, kind, size)
			.into_iter()
			.filter_map(|step| match step {
				api::Command::Skip => None,
				api::Command::Truncate(at) => Some(Operation::Truncate(at)),
				api::Command::Write(at, data) => Some(Operation::Write(at, data)),
				api::Command::Sync => Some(Operation::Sync),
			})
	}
}

#[cfg(test)]
mod test;
