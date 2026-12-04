//! The differential fuzz target's body: the same bytes through a candidate decoder and a
//! reference one.
//!
//! H.264 leaves error concealment unspecified, so decoders may differ on a corrupt stream. The
//! candidate, kodecs-h264's decoder, is compared where it and the reference, FFmpeg failing on
//! every error it detects, both decode the stream, and the stream keeps to the tools
//! kodecs-h264 decodes ([`in_baseline`]), which FFmpeg's are wider than; otherwise the
//! candidate need only return pictures or an error without panicking.
//!
//! The candidate may fail where the reference decodes: it refuses spec violations FFmpeg
//! decodes past, such as slice data after the picture's last macroblock, an `mb_skip_run` past
//! it, or a block's `TotalCoeff` and `total_zeros` exceeding its coefficients. The conformance
//! tests check that it decodes every valid stream.

use kodecs_h264_harness::kodecs::Kodecs;
use kodecs_h264_harness::{Decoder, Result, access_units, in_baseline};

use crate::ffmpeg::Ffmpeg;

/// One decoded picture: its access unit's id, size, and I420 samples.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded {
	/// The id of the access unit it came from.
	pub id: u64,
	/// Luma width and height.
	pub size: (usize, usize),
	/// Planar I420.
	pub i420: Vec<u8>,
}

/// Decodes `stream` whole with `decoder`, returning its pictures in output order.
pub fn decode(decoder: &mut dyn Decoder, stream: &[u8]) -> Result<Vec<Decoded>> {
	let units = access_units(stream, false)?;
	let mut pictures = Vec::new();
	let mut drain = |decoder: &mut dyn Decoder| -> Result<()> {
		while let Some(picture) = decoder.receive()? {
			let mut i420 = Vec::with_capacity(picture.i420_len());
			picture.write_i420(&mut i420);
			pictures.push(Decoded {
				id: picture.id,
				size: (picture.width, picture.height),
				i420,
			});
		}
		Ok(())
	};
	for (id, au) in units.iter(stream).enumerate() {
		decoder.send(au, id as u64)?;
		drain(decoder)?;
	}
	decoder.flush()?;
	drain(decoder)?;
	Ok(pictures)
}

/// Decodes `data` with the candidate and the reference, panicking where the stream keeps to
/// kodecs-h264's tools, both decode it, and the candidate's pictures differ.
pub fn differential(data: &[u8]) {
	// Run on every input, so a panic out of scope still fails.
	let candidate = decode(&mut Kodecs::new(), data);
	if !in_baseline(data) {
		return;
	}
	let Ok(candidate) = candidate else {
		return;
	};
	let Ok(reference) = decode(&mut Ffmpeg::strict().expect("FFmpeg opens"), data) else {
		return;
	};
	// A stream with no picture has nothing to compare, and decoders differ on whether an
	// access unit with no picture is an error.
	if reference.is_empty() {
		return;
	}
	assert_eq!(
		candidate.len(),
		reference.len(),
		"the candidate output as many pictures as the reference"
	);
	for (index, (candidate, reference)) in candidate.iter().zip(&reference).enumerate() {
		assert_eq!(
			candidate.size, reference.size,
			"picture {index} has the reference's size"
		);
		assert!(
			candidate.i420 == reference.i420,
			"picture {index} matches the reference"
		);
	}
}
