//! Opaque codec sample entries for initializing a CMAF track.

use super::Mux;
use crate::{Error, FourCC, Result, api};
use std::num::NonZeroU32;

/// File type and compatibility information for the `ftyp` box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Brands<'a> {
	/// Major brand.
	pub major: FourCC,
	/// Minor version number.
	pub minor: u32,
	/// Compatible brands in file order.
	pub compatible: &'a [FourCC],
}

/// The media kind used when synthesizing a track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackKind {
	/// Visual media with displayed dimensions in pixels.
	Video {
		/// Displayed width in pixels.
		width: u16,
		/// Displayed height in pixels.
		height: u16,
	},
	/// Sound media.
	Audio,
	/// Timed text or subtitles.
	Text,
}

/// One track in a synthesized initialization segment.
///
/// Only video tracks carry dimensions.
///
/// ```compile_fail,E0560
/// # use kodecs_mp4::fmp4::{InitTrack, TrackKind};
/// # fn audio(track: InitTrack<'_>) {
/// let _ = InitTrack { kind: TrackKind::Audio, width: 320, height: 180, ..track };
/// # }
/// ```
#[derive(Clone, Copy, Debug)]
pub struct InitTrack<'a> {
	/// Unique nonzero track ID.
	pub id: NonZeroU32,
	/// Media ticks per second, nonzero.
	pub timescale: NonZeroU32,
	/// Media handler and, for video, displayed dimensions.
	pub kind: TrackKind,
	/// Four-character sample format.
	pub entry_kind: FourCC,
	/// Complete sample entry after its size and type, including codec boxes.
	pub entry_body: &'a [u8],
	/// Default sample duration in ticks.
	pub duration: u32,
	/// Default sample size in bytes.
	pub size: u32,
	/// Default ISO sample flags.
	pub flags: u32,
	/// Media time presented at the start of the track, such as an Opus pre-skip.
	pub media_start: Option<u64>,
}

impl Mux {
	/// Synthesize an initialization segment with one opaque sample entry per track.
	pub fn init(brands: Brands<'_>, tracks: &[InitTrack<'_>], mut emit: impl FnMut(&[u8])) -> Result<()> {
		let mut raw = Vec::new();
		let len = brands
			.compatible
			.len()
			.checked_mul(4)
			.and_then(|len| len.checked_add(8))
			.ok_or(Error::OutputOverflow)?;
		raw.try_reserve_exact(len).map_err(|_| Error::OutputOverflow)?;
		raw.extend_from_slice(&brands.major.as_bytes());
		raw.extend_from_slice(&brands.minor.to_be_bytes());
		for brand in brands.compatible {
			raw.extend_from_slice(&brand.as_bytes());
		}
		let mut native = Vec::new();
		native.try_reserve(tracks.len()).map_err(|_| Error::OutputOverflow)?;
		for track in tracks {
			let (kind, width, height) = match track.kind {
				TrackKind::Video { width, height } => (0, width, height),
				TrackKind::Audio => (1, 0, 0),
				TrackKind::Text => (2, 0, 0),
			};
			native.push(api::InitTrack {
				id: track.id.get(),
				timescale: track.timescale.get(),
				kind,
				width,
				height,
				entry_kind: track.entry_kind.into(),
				entry_body: track.entry_body,
				defaults: api::Values {
					duration: track.duration,
					size: track.size,
					flags: track.flags,
					description: 1,
				},
				media_start: track.media_start,
			});
		}
		let bytes = api::init(&raw, native).map_err(Error::fault)?;
		emit(&bytes);
		Ok(())
	}
}
