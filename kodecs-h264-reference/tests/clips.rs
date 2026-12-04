//! Every capture the benchmarks decode is a valid stream in kodecs-h264's scope, which FFmpeg,
//! failing on every error it detects, decodes one picture per access unit at its SPS's size. The
//! captures hold no reference output, so OpenH264 is checked against FFmpeg, picture by picture
//! matched by access unit. AMD's VA-API decoder agreed with FFmpeg bit for bit on the captures
//! OpenH264 differs on.

use std::sync::OnceLock;

use kodecs_h264_harness::{Decoder, Result, access_units, clip, in_scope};
use kodecs_h264_reference::ffmpeg::Ffmpeg;
use kodecs_h264_reference::fuzz::{Decoded, decode};
use kodecs_h264_reference::openh264::OpenH264;

/// The captures OpenH264 decodes a few samples of some B pictures wrong in: every High stream,
/// which alone codes B-frames, but x264's screen capture.
const OPENH264_FAILS: &[&str] = &[
	"nvenc-camera-high-1080p",
	"nvenc-screen-high-1080p",
	"vaapi-amd-camera-high-1080p",
	"vaapi-amd-screen-high-1080p",
	"vaapi-intel-camera-high-1080p",
	"vaapi-intel-screen-high-1080p",
	"videotoolbox-camera-high-1080p",
	"videotoolbox-screen-high-1080p",
	"x264-camera-high-1080p",
];

/// A capture and FFmpeg's pictures of it, by access unit.
struct Capture {
	name: &'static str,
	stream: Vec<u8>,
	pictures: Vec<Decoded>,
}

/// `stream`'s pictures through `decoder`, by access unit.
fn pictures<D: Decoder>(decoder: Result<D>, stream: &[u8]) -> Result<Vec<Decoded>> {
	let mut pictures = decode(&mut decoder?, stream)?;
	pictures.sort_by_key(|picture| picture.id);
	Ok(pictures)
}

/// Every capture, decoded by FFmpeg once for all the tests in this binary.
fn captures() -> &'static [Capture] {
	static CAPTURES: OnceLock<Vec<Capture>> = OnceLock::new();
	CAPTURES.get_or_init(|| {
		let names = clip::captures();
		assert!(!names.is_empty(), "inputs.txt lists captures");
		names
			.into_iter()
			.map(|name| {
				let stream = clip::bitstream(name).unwrap_or_else(|err| panic!("{name}: {err}"));
				let pictures =
					pictures(Ffmpeg::strict(), &stream).unwrap_or_else(|err| panic!("{name}: FFmpeg: {err}"));
				Capture { name, stream, pictures }
			})
			.collect()
	})
}

/// Fails, listing every capture that fails `check`.
fn check_all(check: impl Fn(&Capture) -> std::result::Result<(), String>) {
	let failures: Vec<_> = captures()
		.iter()
		.filter_map(|capture| check(capture).err().map(|err| format!("{}: {err}", capture.name)))
		.collect();
	assert!(
		failures.is_empty(),
		"{} captures:\n{}",
		failures.len(),
		failures.join("\n")
	);
}

/// Each capture is in scope, and FFmpeg decodes one picture per access unit at its size.
#[test]
fn ffmpeg() {
	check_all(|capture| {
		if !in_scope(&capture.stream) {
			return Err("outside kodecs-h264's scope".into());
		}
		let units = access_units(&capture.stream, true).map_err(|err| err.to_string())?;
		if capture.pictures.len() != units.0.len() {
			return Err(format!(
				"FFmpeg decoded {} pictures from {} access units",
				capture.pictures.len(),
				units.0.len()
			));
		}
		for (id, (picture, unit)) in capture.pictures.iter().zip(&units.0).enumerate() {
			if picture.id != id as u64 || Some(picture.size) != unit.size {
				return Err(format!(
					"FFmpeg output {:?} for access unit {}, where access unit {id} crops to {:?}",
					picture.size, picture.id, unit.size
				));
			}
		}
		Ok(())
	});
}

/// OpenH264 decodes FFmpeg's pictures from every capture outside `OPENH264_FAILS`, and not from
/// any inside it, so the list stays exact.
#[test]
fn openh264() {
	check_all(|capture| {
		let matches = pictures(OpenH264::new(), &capture.stream)
			.map_err(|err| err.to_string())
			.and_then(|pictures| {
				if pictures.len() != capture.pictures.len() {
					return Err(format!(
						"decoded {} pictures, FFmpeg {}",
						pictures.len(),
						capture.pictures.len()
					));
				}
				match pictures
					.iter()
					.zip(&capture.pictures)
					.find(|(ours, theirs)| ours != theirs)
				{
					Some((picture, _)) => Err(format!("differs from FFmpeg on access unit {}", picture.id)),
					None => Ok(()),
				}
			});
		match (matches, OPENH264_FAILS.contains(&capture.name)) {
			(Ok(()), false) | (Err(_), true) => Ok(()),
			(Ok(()), true) => Err("matched FFmpeg, but is listed as failing".into()),
			(Err(err), false) => Err(format!("OpenH264 {err}")),
		}
	});
}
