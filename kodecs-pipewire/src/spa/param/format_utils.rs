//! Read the properties of a negotiated SPA format.
use super::{
	audio::AudioInfoRaw,
	format::{MediaSubtype, MediaType},
	video::VideoInfoRaw,
};
use crate::{
	api,
	spa::{
		pod::Pod,
		sys,
		utils::{
			Fraction, Rectangle,
			result::{Error, SpaSuccess},
		},
	},
};

const BIG: bool = cfg!(target_endian = "big");

fn invalid() -> Error {
	Error::new(libc::EINVAL)
}

/// Read the media type and subtype IDs without validating media-specific properties.
/// Returns `EINVAL` for a malformed object, a non-format POD or missing or undecodable IDs.
pub fn parse_format(format: &Pod) -> Result<(MediaType, MediaSubtype), Error> {
	let (kind, subtype) = api::media(format.as_bytes(), BIG).ok_or_else(invalid)?;
	Ok((MediaType(kind), MediaSubtype(subtype)))
}

pub(super) fn video(pod: &Pod, info: &mut VideoInfoRaw) -> Result<SpaSuccess, Error> {
	let v = api::video(pod.as_bytes(), BIG).ok_or_else(invalid)?;
	let mut raw = info.as_raw();
	raw.flags = v.flags;
	macro_rules! apply {
		($($field:ident),+) => { $(if let Some(value) = v.$field { raw.$field = value; })+ };
	}
	apply!(
		format,
		modifier,
		views,
		interlace_mode,
		multiview_flags,
		chroma_site,
		color_range,
		color_matrix,
		transfer_function,
		color_primaries
	);
	if let Some(mode) = v.multiview_mode {
		raw.multiview_mode = mode as i32;
	}
	if let Some((width, height)) = v.size {
		raw.size = Rectangle { width, height };
	}
	let fraction = |(num, denom)| Fraction { num, denom };
	raw.framerate = v.framerate.map_or(raw.framerate, fraction);
	raw.max_framerate = v.max_framerate.map_or(raw.max_framerate, fraction);
	raw.pixel_aspect_ratio = v.pixel_aspect_ratio.map_or(raw.pixel_aspect_ratio, fraction);
	*info = VideoInfoRaw::from_raw(raw);
	Ok(SpaSuccess::Sync(0))
}

pub(super) fn audio(pod: &Pod, info: &mut AudioInfoRaw) -> Result<SpaSuccess, Error> {
	let a = api::audio(
		pod.as_bytes(),
		BIG,
		info.format().as_raw(),
		info.rate(),
		info.channels(),
	)
	.ok_or_else(invalid)?;
	*info = AudioInfoRaw::from_raw(sys::spa_audio_info_raw {
		format: a.format,
		rate: a.rate,
		channels: a.channels,
		flags: a.flags,
		position: a.position,
	});
	Ok(SpaSuccess::Sync(0))
}
