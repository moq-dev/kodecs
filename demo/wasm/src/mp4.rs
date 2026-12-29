//! Demux a whole MP4 or fMP4 file into the Annex B stream of its video track.

use crate::error;
use kodecs_mp4::{FourCC, mp4::Index};
use wasm_bindgen::prelude::*;

const START_CODE: [u8; 4] = [0, 0, 0, 1];

/// The first AVC or HEVC track of a file, as Annex B with its parameter sets in front.
#[wasm_bindgen]
pub struct Mp4 {
	pub hevc: bool,
	annex_b: Vec<u8>,
}

#[wasm_bindgen]
impl Mp4 {
	#[wasm_bindgen(constructor)]
	pub fn new(file: &[u8]) -> Result<Self, JsError> {
		demux(file).map_err(|e| error(format!("Invalid MP4: {e}")))
	}

	pub fn annex_b(self) -> Vec<u8> {
		self.annex_b
	}
}

/// Whether a sample entry holds HEVC, or `None` if it is neither AVC nor HEVC.
fn is_hevc(kind: FourCC) -> Option<bool> {
	match &kind.as_bytes() {
		b"avc1" | b"avc3" => Some(false),
		b"hvc1" | b"hev1" => Some(true),
		_ => None,
	}
}

fn demux(file: &[u8]) -> Result<Mp4, String> {
	let index = Index::parse(file).map_err(|e| e.to_string())?;
	// Leave audio entries unread, since damage to one does not affect the video.
	let video = |handler: FourCC| handler == FourCC::new(*b"vide");
	for track in index.tracks.iter().filter(|track| video(track.handler)) {
		let entry = track.entry().map_err(|e| e.to_string())?;
		let Some(hevc) = is_hevc(entry.kind) else {
			continue;
		};
		let mut config = Reader(entry.config.ok_or("missing video configuration")?);
		let mut annex_b = Vec::with_capacity(file.len());
		let length_size = if hevc {
			hvcc(&mut config, &mut annex_b)
		} else {
			avcc(&mut config, &mut annex_b)
		}
		.ok_or("damaged video configuration")?;
		for sample in &track.samples {
			// The index keeps every sample inside the file.
			let start = usize::try_from(sample.offset).map_err(|e| e.to_string())?;
			let mut data = Reader(&file[start..][..sample.size as usize]);
			while !data.0.is_empty() {
				let nal = data.prefixed(length_size).filter(|nal| !nal.is_empty());
				push(&mut annex_b, nal.ok_or("damaged NAL length")?);
			}
		}
		return Ok(Mp4 { hevc, annex_b });
	}
	for track in &index.skipped {
		if track.kind.and_then(is_hevc).is_some() {
			return Err(format!("cannot read video track {}: {}", track.id, track.reason));
		}
	}
	Err("no AVC or HEVC track".to_owned())
}

fn push(annex_b: &mut Vec<u8>, nal: &[u8]) {
	annex_b.extend_from_slice(&START_CODE);
	annex_b.extend_from_slice(nal);
}

/// Copies the parameter sets of an `avcC` record and returns its NAL length size (ISO/IEC 14496-15, 5.3.3.1).
fn avcc(config: &mut Reader, annex_b: &mut Vec<u8>) -> Option<usize> {
	let &[1, _, _, _, length, sps] = config.take(6)? else {
		return None;
	};
	sets(config, usize::from(sps & 31), annex_b)?;
	let pps = config.uint(1)?;
	sets(config, pps, annex_b)?;
	length_size(length)
}

/// Copies the parameter sets of an `hvcC` record and returns its NAL length size (ISO/IEC 14496-15, 8.3.3.1).
fn hvcc(config: &mut Reader, annex_b: &mut Vec<u8>) -> Option<usize> {
	let &[1, .., length, arrays] = config.take(23)? else {
		return None;
	};
	for _ in 0..arrays {
		config.take(1)?;
		let count = config.uint(2)?;
		sets(config, count, annex_b)?;
	}
	length_size(length)
}

fn sets(config: &mut Reader, count: usize, annex_b: &mut Vec<u8>) -> Option<()> {
	for _ in 0..count {
		push(annex_b, config.prefixed(2).filter(|nal| !nal.is_empty())?);
	}
	Some(())
}

/// Lengths take 1, 2 or 4 bytes. The value for 3 is reserved.
fn length_size(byte: u8) -> Option<usize> {
	let size = usize::from(byte & 3) + 1;
	(size != 3).then_some(size)
}

/// The bytes left to read.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
	fn take(&mut self, len: usize) -> Option<&'a [u8]> {
		let (head, rest) = self.0.split_at_checked(len)?;
		self.0 = rest;
		Some(head)
	}

	/// A big-endian integer of at most 4 bytes.
	fn uint(&mut self, len: usize) -> Option<usize> {
		Some(self.take(len)?.iter().fold(0, |n, &b| n << 8 | usize::from(b)))
	}

	/// The bytes behind a length of `len` bytes.
	fn prefixed(&mut self, len: usize) -> Option<&'a [u8]> {
		let size = self.uint(len)?;
		self.take(size)
	}
}
