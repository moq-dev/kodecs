//! The differential fuzz target's body: the same bytes through a candidate decoder and a
//! reference one.
//!
//! H.264 leaves error concealment unspecified, so decoders may differ on a corrupt stream. The
//! candidate's pictures are compared only where the reference, FFmpeg failing on every error
//! it detects, decodes the stream cleanly, and the stream is in kodecs-h264's scope
//! ([`in_scope`]), which FFmpeg's is wider than; otherwise the candidate need only return
//! pictures or an error without panicking.

use kodecs_h264_harness::{Decoder, Result, access_units, in_scope};

use crate::{ffmpeg::Ffmpeg, openh264::OpenH264};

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

/// Decodes `data` with the candidate and the reference, panicking where the stream is in scope,
/// the reference decodes it cleanly, and the candidate's pictures differ.
///
/// The candidate is OpenH264 until kodecs-h264 decodes, which proves the harness first.
pub fn differential(data: &[u8]) {
	// Run on every input, so a panic out of scope still fails.
	let candidate = decode(&mut OpenH264::new().expect("OpenH264 opens"), data);
	if !in_scope(data) {
		return;
	}
	let Ok(reference) = decode(&mut Ffmpeg::strict().expect("FFmpeg opens"), data) else {
		return;
	};
	// A stream with no picture has nothing to compare, and decoders differ on whether an
	// access unit with no picture is an error.
	if reference.is_empty() {
		return;
	}
	match candidate {
		Ok(candidate) => {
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
		Err(err) => panic!(
			"the candidate failed where the reference decoded {} pictures: {err}",
			reference.len()
		),
	}
}
