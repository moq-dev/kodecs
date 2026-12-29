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
use crate::{Error, FourCC, Result, SampleEntry, api, boxes::id};
use std::num::NonZeroU32;

fn reserve(out: &mut Vec<u8>, len: usize) -> Result<()> {
	out.try_reserve(len).map_err(|_| Error::OutputOverflow)
}

/// Streaming path. Emit only the exact header. The caller can then forward
/// the announced body directly, without a usize conversion or payload buffer.
pub(crate) fn write_header(out: &mut Vec<u8>, kind: u32, len: u64) -> Result<()> {
	let header = api::write_header(kind, len).map_err(Error::fault)?;
	reserve(out, header.1)?;
	out.extend_from_slice(header.0.get(..header.1).ok_or(Error::OutputOverflow)?);
	Ok(())
}

/// All fallible work precedes the first change to the output.
pub(crate) fn append(out: &mut Vec<u8>, kind: u32, body: &[u8]) -> Result<()> {
	let size = u64::try_from(body.len()).map_err(|_| Error::TooLarge(kind.into()))?;
	let total = api::encoded_size(kind, size).map_err(Error::fault)?;
	reserve(out, usize::try_from(total).map_err(|_| Error::TooLarge(kind.into()))?)?;
	write_header(out, kind, size)?;
	out.extend_from_slice(body);
	Ok(())
}

/// Preserve even noncanonical extended headers and opaque spatial children.
pub(crate) fn entry(out: &mut Vec<u8>, value: SampleEntry<'_>) -> Result<()> {
	reserve(out, value.encoded.len())?;
	out.extend_from_slice(value.encoded);
	Ok(())
}

pub(crate) fn timing(
	out: &mut Vec<u8>,
	kind: u32,
	value: NonZeroU32,
	duration: Option<u64>,
	language: Option<&str>,
) -> Result<()> {
	let (body, body_len) = api::write_timing(
		kind,
		value.get(),
		duration,
		language.unwrap_or("und").as_bytes(),
		api::Layout {
			volume: 0,
			width: 0,
			height: 0,
			flags: 3,
			next: u32::MAX,
		},
	)
	.map_err(Error::fault)?;
	append(out, kind, body.get(..body_len).ok_or(Error::OutputOverflow)?)
}

pub(crate) fn constant_sizes(out: &mut Vec<u8>, size: NonZeroU32, count: u32) -> Result<()> {
	let body = [0u32.to_be_bytes(), size.get().to_be_bytes(), count.to_be_bytes()].concat();
	append(out, id(b"stsz"), &body)
}

pub(crate) fn nul_terminated(out: &mut Vec<u8>, text: &str) -> Result<()> {
	api::check_text(text.as_bytes()).map_err(Error::fault)?;
	reserve(
		out,
		text.len()
			.checked_add(1)
			.ok_or(Error::TooLarge(FourCC::new(*b"hdlr")))?,
	)?;
	out.extend_from_slice(text.as_bytes());
	out.push(0);
	Ok(())
}
