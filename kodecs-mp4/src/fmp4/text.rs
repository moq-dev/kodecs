//! Bounded timed-text sample framing for WebVTT and TTML.

use crate::{Error, FourCC, Result, api};

/// One WebVTT cue in an `wvtt` sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cue<'a> {
	/// Optional cue identifier.
	pub id: Option<&'a str>,
	/// Cue settings, such as `line:90% align:center`.
	pub settings: Option<&'a str>,
	/// Optional inline timestamp origin for this cue.
	pub origin: Option<&'a str>,
	/// Cue payload without a trailing NUL.
	pub text: &'a str,
}

/// Append WebVTT cue boxes to one sample. Text is copied only into the output.
pub fn write_wvtt(cues: &[Cue<'_>], out: &mut Vec<u8>) -> Result<()> {
	let start = out.len();
	if cues.is_empty() {
		api::empty_wvtt(out).map_err(Error::fault)?;
		return Ok(());
	}
	for cue in cues {
		let result = api::wvtt(
			out,
			cue.id.unwrap_or("").as_bytes(),
			cue.settings.unwrap_or("").as_bytes(),
			cue.origin.unwrap_or("").as_bytes(),
			cue.text.as_bytes(),
		)
		.map_err(Error::fault);
		if let Err(error) = result {
			out.truncate(start);
			return Err(error);
		}
	}
	Ok(())
}

/// Validate a complete WebVTT sample made of `vttc` cue boxes or one empty `vtte` box.
pub fn validate_wvtt(data: &[u8]) -> Result<()> {
	api::check_wvtt(data).map(|_| ()).map_err(Error::fault)
}

/// Read the cues in a complete WebVTT sample without copying their text.
/// `vtte` and `vtta` comment samples produce no cues.
pub fn read_wvtt(data: &[u8]) -> Result<Vec<Cue<'_>>> {
	fn utf8(data: &[u8]) -> Result<&str> {
		core::str::from_utf8(data).map_err(|_| Error::Invalid(FourCC::new(*b"wvtt")))
	}

	let count = api::check_wvtt(data).map_err(Error::fault)?;
	let mut cues = Vec::new();
	cues.try_reserve_exact(count as usize).map_err(|_| Error::OutOfMemory)?;
	let mut rest = data;
	for _ in 0..count {
		let (cue, next) = api::next_cue(rest).map_err(Error::fault)?.ok_or(Error::State)?;
		rest = next;
		cues.push(Cue {
			id: cue.id.map(utf8).transpose()?,
			settings: cue.settings.map(utf8).transpose()?,
			origin: cue.origin.map(utf8).transpose()?,
			text: utf8(cue.text)?,
		});
	}
	Ok(cues)
}

/// Validate a TTML sample before forwarding it as an `stpp` payload.
pub fn validate_stpp(data: &[u8]) -> Result<&str> {
	let text = core::str::from_utf8(data).map_err(|_| Error::Invalid(FourCC::new(*b"stpp")))?;
	api::stpp(data).map_err(Error::fault)?;
	Ok(text)
}
