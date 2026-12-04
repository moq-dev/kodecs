//! The streams the benchmarks decode: conformance streams, and real camera and screen captures
//! encoded as live streams by x264 and by hardware encoders.
//!
//! A capture is input `clip-<name>` of `/inputs.txt`, a bare Annex B stream without reference
//! output, which only `just bench` and `just reference` fetch. `clips/` holds the scripts that
//! made them, and the harness README lists them.

use std::path::PathBuf;

use crate::conformance::{self, Archive};
use crate::{Error, Result, inputs};

/// Every capture, by name, such as `x264-camera-high-1080p`.
pub fn captures() -> Vec<&'static str> {
	inputs::all()
		.filter(|input| input.url.ends_with(".264"))
		.filter_map(|input| input.name.strip_prefix("clip-"))
		.collect()
}

/// The bitstream of `name`: a conformance stream from its archive, or a capture.
pub fn bitstream(name: &str) -> Result<Vec<u8>> {
	if let Some(stream) = conformance::stream(name) {
		return Archive::open(stream)?.bitstream();
	}
	let path = capture(name)?;
	std::fs::read(&path).map_err(|source| Error::Io { path, source })
}

/// Where `just fetch` keeps capture `name`: under its URL's file name.
fn capture(name: &str) -> Result<PathBuf> {
	let input = inputs::find(&format!("clip-{name}"))?;
	let file = input
		.url
		.rsplit('/')
		.next()
		.filter(|file| file.ends_with(".264"))
		.ok_or_else(|| Error::Missing(format!("{name} is no conformance stream or capture")))?;
	input.file(file)
}
