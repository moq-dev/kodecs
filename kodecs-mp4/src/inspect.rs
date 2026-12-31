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
	Error, FourCC, Result, api,
	boxes::{id, required, siblings},
	tables::*,
};

/// Movie header and borrowed track descriptions.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct Init<'a> {
	/// Movie ticks per second.
	pub timescale: u32,
	/// Movie duration in movie ticks, if known.
	pub duration: Option<u64>,
	/// Nero chapter list payload, if present.
	pub chapters: Option<&'a [u8]>,
	moov: &'a [u8],
	mvex: &'a [u8],
}

impl<'a> Init<'a> {
	/// Find one movie and validate its header and child framing.
	/// Tracks and codec fields are checked lazily by their iterators.
	pub fn parse(data: &'a [u8]) -> Result<Self> {
		Self::from_body(required(data, None, b"moov")?)
	}

	pub(crate) fn from_body(moov: &'a [u8]) -> Result<Self> {
		let parent = Some(id(b"moov"));
		let header = api::timing(id(b"mvhd"), required(moov, parent, b"mvhd")?).map_err(Error::fault)?;
		let mvex = api::unique(moov, parent, id(b"mvex"))
			.map_err(Error::fault)?
			.unwrap_or_default();
		let chapters = match api::unique(moov, parent, id(b"udta")).map_err(Error::fault)? {
			Some(bytes) => api::unique(bytes, Some(id(b"udta")), id(b"chpl")).map_err(Error::fault)?,
			None => None,
		};
		Ok(Self {
			timescale: header.value,
			duration: header.duration,
			chapters,
			moov,
			mvex,
		})
	}

	/// Track headers in file order. No allocation depends on a table count.
	pub fn tracks(self) -> impl Iterator<Item = Result<Track<'a>>> {
		siblings(self.moov, id(b"moov"), Some(id(b"trak"))).map(|child| {
			let child = child?;
			let track = api::track(child.body).map_err(Error::fault)?;
			let tkhd = required(child.body, Some(id(b"trak")), b"tkhd")?;
			let (volume, matrix) = api::tkhd_layout(tkhd).map_err(Error::fault)?;
			if let Some(edits) = track.edits {
				ElstView::new(edits)?;
			}
			for item in siblings(track.stbl, id(b"stbl"), None) {
				let item = item?;
				match &item.kind.to_be_bytes() {
					b"stts" => {
						SttsView::new(item.body)?;
					}
					b"ctts" => {
						CttsView::new(item.body)?;
					}
					b"stsc" => {
						StscView::new(item.body)?;
					}
					b"stss" => {
						StssView::new(item.body)?;
					}
					b"stsz" => {
						StszView::new(item.body)?;
					}
					b"stco" => {
						StcoView::new(item.body)?;
					}
					b"co64" => {
						Co64View::new(item.body)?;
					}
					_ => {}
				}
			}
			Ok(Track {
				id: track.id,
				timescale: track.media.value,
				duration: track.media.duration,
				language: track.media.language,
				handler: track.handler.into(),
				volume,
				matrix,
				entries: track.entries,
				version: track.version,
				chapter_tracks: track.chapters,
				encoded: child.encoded,
			})
		})
	}

	/// Per-track movie defaults for fragments, keyed by track ID.
	pub fn defaults(self) -> impl Iterator<Item = Result<Defaults>> + 'a {
		siblings(self.mvex, id(b"mvex"), Some(id(b"trex"))).map(|child| {
			Ok(Defaults::inspect(
				api::defaults(id(b"trex"), child?.body).map_err(Error::fault)?,
			))
		})
	}
}

/// The media fields of one track.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct Track<'a> {
	/// Nonzero track ID.
	pub id: u32,
	/// Media ticks per second.
	pub timescale: u32,
	/// Duration in media ticks.
	pub duration: Option<u64>,
	/// Packed ISO-639 language code from `mdhd`, retained for reauthoring.
	pub language: u16,
	/// Handler type, for example `vide` or `soun`.
	pub handler: FourCC,
	/// Track volume in 8.8 fixed-point units.
	pub volume: u16,
	/// The original tkhd transformation matrix in 16.16 fixed-point words.
	pub matrix: [i32; 9],
	/// QuickTime chapter track IDs in file order, as big-endian words.
	pub chapter_tracks: Option<&'a [u8]>,
	entries: &'a [u8],
	version: u8,
	encoded: &'a [u8],
}

impl<'a> Track<'a> {
	/// Codec descriptions in sample-description index order (first index is 1).
	pub fn entries(self) -> impl Iterator<Item = Result<SampleEntry<'a>>> {
		entries(self.entries, self.version)
	}

	/// The complete original `trak` box, including its header.
	pub fn encoded(self) -> &'a [u8] {
		self.encoded
	}
}

/// A sample entry. Unrecognized codecs retain their complete original bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SampleEntry<'a> {
	/// Sample format, such as `avc1`.
	pub kind: FourCC,
	/// Raw decoder configuration box body, or format-specific bytes after the
	/// common prefix for timed text. For `mp4a` these are the DecoderSpecificInfo
	/// bytes, an AudioSpecificConfig only when [`Esds::object_type_indication`]
	/// is `0x40`.
	pub config: Option<&'a [u8]>,
	/// Sound fields for known audio formats.
	pub audio: Option<Audio>,
	/// Image fields for known visual formats.
	pub visual: Option<Visual<'a>>,
	pub(crate) encoded: &'a [u8],
}

impl<'a> SampleEntry<'a> {
	/// The complete original sample-entry box, including its size and kind.
	pub fn encoded(self) -> &'a [u8] {
		self.encoded
	}
}

/// Audio fields common to sound descriptions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Audio {
	/// Channel count, including the QuickTime v2 override.
	pub channels: u32,
	/// Decoder config descriptor of an `mp4a` entry that has an `esds` box.
	pub esds: Option<Esds>,
	rate_bits: u64,
}

impl Audio {
	/// Rate in Hz, from an ISO `srat` box if there is one. The fractional part of QuickTime sound v2 is kept.
	pub fn sample_rate(self) -> f64 {
		f64::from_bits(self.rate_bits)
	}
}

/// Codec and bitrates from an MPEG-4 decoder config descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Esds {
	/// Codec of the stream, such as `0x40` for MPEG-4 audio or `0x6b` for MP3.
	pub object_type_indication: u8,
	/// Maximum bits per second, as written. Some files store zero for unknown.
	pub max_bitrate: u32,
	/// Average bits per second, or zero if variable or unknown.
	pub avg_bitrate: u32,
}

/// Video dimensions and optional opaque metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Visual<'a> {
	/// Encoded width.
	pub width: u16,
	/// Encoded height.
	pub height: u16,
	/// Color information box body.
	pub colr: Option<&'a [u8]>,
	/// The nclx full-range bit, when present.
	pub full_range: Option<bool>,
	/// Horizontal and vertical pixel spacing.
	pub pasp: Option<(u32, u32)>,
	/// Raw stereo video box body.
	pub st3d: Option<&'a [u8]>,
	/// Raw spherical video box body, including its children.
	pub sv3d: Option<&'a [u8]>,
}

/// The entries of an `stsd` of this `version`.
pub(crate) fn entries(data: &[u8], version: u8) -> impl Iterator<Item = Result<SampleEntry<'_>>> {
	siblings(data, id(b"stsd"), None).map(move |entry| {
		let entry = entry?;
		let d = api::describe(entry.kind, entry.body, version).map_err(Error::fault)?;
		Ok(SampleEntry {
			kind: entry.kind.into(),
			encoded: entry.encoded,
			config: d.config,
			audio: d.audio.map(|a| Audio {
				channels: a.channels,
				esds: d.esds.map(|e| Esds {
					object_type_indication: e.object_type,
					max_bitrate: e.max_bitrate,
					avg_bitrate: e.avg_bitrate,
				}),
				rate_bits: a.double_bits.unwrap_or_else(|| {
					a.rate
						.map_or_else(|| f64::from(a.fixed_rate) / 65536.0, f64::from)
						.to_bits()
				}),
			}),
			visual: d.visual.map(|v| Visual {
				width: v.width,
				height: v.height,
				colr: v.colr,
				full_range: v.full_range,
				pasp: v.pasp,
				st3d: v.st3d,
				sv3d: v.sv3d,
			}),
		})
	})
}

/// Fields shared by movie defaults and track fragment overrides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Defaults {
	/// Track ID.
	pub id: u32,
	/// One-based sample description index.
	pub description: Option<u32>,
	/// Default sample duration in media ticks.
	pub duration: Option<u32>,
	/// Default sample size in bytes.
	pub size: Option<u32>,
	/// Default sample flags.
	pub flags: Option<u32>,
}
impl Defaults {
	fn inspect(d: api::Defaults) -> Self {
		Self {
			id: d.id,
			description: d.description,
			duration: d.duration,
			size: d.size,
			flags: d.flags,
		}
	}
}

/// Header of a single movie fragment.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct Fragment<'a> {
	/// Movie fragment sequence number.
	pub sequence: u32,
	pub(crate) moof: &'a [u8],
}

/// Header of one track fragment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct FragmentTrack {
	/// Defaults overriding those of the initialization segment.
	pub defaults: Defaults,
	/// Base decode time in media ticks.
	pub decode_time: Option<u64>,
	/// Explicit base byte offset.
	pub base_offset: Option<u64>,
	/// The default base is the start of this movie fragment.
	pub default_base_is_moof: bool,
	/// The track fragment contains no media (tfhd duration-is-empty).
	pub duration_is_empty: bool,
	/// Total declared sample count across runs.
	pub sample_count: u64,
}

impl<'a> Fragment<'a> {
	/// Inspect a complete movie fragment box, optionally alongside other boxes.
	pub fn parse(data: &'a [u8]) -> Result<Self> {
		let moof = required(data, None, b"moof")?;
		Self::from_body(moof)
	}

	pub(crate) fn from_body(moof: &'a [u8]) -> Result<Self> {
		let sequence = api::sequence(required(moof, Some(id(b"moof")), b"mfhd")?).map_err(Error::fault)?;
		Ok(Self { sequence, moof })
	}
	/// Inspect every moof in a complete segment, including multi-chunk CMAF.
	/// An error ends iteration. As with parse, the track fields are lazy.
	pub fn iter(mut data: &'a [u8]) -> impl Iterator<Item = Result<Self>> + 'a {
		core::iter::from_fn(move || {
			let rest = core::mem::take(&mut data);
			match api::find(rest, None, id(b"moof")) {
				Ok(Some(item)) => Some(Self::from_body(item.body).inspect(|_| data = item.rest)),
				Ok(None) => None,
				Err(error) => Some(Err(Error::fault(error))),
			}
		})
	}

	/// Check each track fragment and its run extents without expanding runs.
	pub fn tracks(self) -> impl Iterator<Item = Result<FragmentTrack>> + 'a {
		siblings(self.moof, id(b"moof"), Some(id(b"traf"))).map(|child| {
			let data = child?.body;
			let (d, decode_time) = api::fragment_track(data).map_err(Error::fault)?;
			let mut sample_count = 0u64;
			for run in siblings(data, id(b"traf"), Some(id(b"trun"))) {
				let count = TrunView::new(run?.body)?.count();
				sample_count = sample_count
					.checked_add(u64::from(count))
					.ok_or(Error::TooLarge(FourCC::new(*b"traf")))?;
			}
			Ok(FragmentTrack {
				defaults: Defaults::inspect(d),
				decode_time,
				base_offset: d.base,
				default_base_is_moof: d.moof_relative,
				duration_is_empty: d.empty,
				sample_count,
			})
		})
	}
}
