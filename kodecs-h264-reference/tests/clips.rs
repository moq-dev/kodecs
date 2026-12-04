//! Every capture the benchmarks decode is a valid stream in kodecs-h264's scope: FFmpeg, failing on
//! every error it detects, decodes one picture per access unit at its SPS's size, and OpenH264
//! decodes the same pictures. The captures hold no reference output, so the two decoders are each
//! other's. OpenH264 guesses how far to reorder rather than following the DPB, so pictures are
//! matched by access unit rather than by output order.

use kodecs_h264_harness::{Decoder, Result, access_units, clip, in_scope};
use kodecs_h264_reference::ffmpeg::Ffmpeg;
use kodecs_h264_reference::fuzz::{Decoded, decode};
use kodecs_h264_reference::openh264::OpenH264;

/// `stream`'s pictures through `decoder`, by access unit.
fn pictures<D: Decoder>(decoder: Result<D>, stream: &[u8]) -> Result<Vec<Decoded>> {
	let mut pictures = decode(&mut decoder?, stream)?;
	pictures.sort_by_key(|picture| picture.id);
	Ok(pictures)
}

/// Why capture `name` fails, if it does.
fn check(name: &str) -> std::result::Result<(), String> {
	let stream = clip::bitstream(name).map_err(|err| err.to_string())?;
	if !in_scope(&stream) {
		return Err("outside kodecs-h264's scope".into());
	}
	let units = access_units(&stream, true).map_err(|err| err.to_string())?;
	let ffmpeg = pictures(Ffmpeg::strict(), &stream).map_err(|err| format!("FFmpeg: {err}"))?;
	let openh264 = pictures(OpenH264::new(), &stream).map_err(|err| format!("OpenH264: {err}"))?;

	if ffmpeg.len() != units.0.len() {
		return Err(format!(
			"FFmpeg decoded {} pictures from {} access units",
			ffmpeg.len(),
			units.0.len()
		));
	}
	for (id, (picture, unit)) in ffmpeg.iter().zip(&units.0).enumerate() {
		if picture.id != id as u64 || Some(picture.size) != unit.size {
			return Err(format!(
				"FFmpeg output {:?} for access unit {}, where access unit {id} crops to {:?}",
				picture.size, picture.id, unit.size
			));
		}
	}
	if openh264.len() != ffmpeg.len() {
		return Err(format!(
			"OpenH264 decoded {} pictures, FFmpeg {}",
			openh264.len(),
			ffmpeg.len()
		));
	}
	match openh264.iter().zip(&ffmpeg).find(|(openh264, ffmpeg)| openh264 != ffmpeg) {
		Some((picture, _)) => Err(format!("OpenH264 and FFmpeg differ on access unit {}", picture.id)),
		None => Ok(()),
	}
}

#[test]
fn captures() {
	let captures = clip::captures();
	assert!(!captures.is_empty(), "inputs.txt lists captures");
	let failures: Vec<_> = captures
		.iter()
		.filter_map(|name| check(name).err().map(|err| format!("{name}: {err}")))
		.collect();
	assert!(
		failures.is_empty(),
		"{} of {} captures:\n{}",
		failures.len(),
		captures.len(),
		failures.join("\n")
	);
}
