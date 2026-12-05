//! Every capture the benchmarks decode is a valid stream in kodecs-h264's scope, which FFmpeg,
//! failing on every error it detects, decodes one picture per access unit at its SPS's size. The
//! captures hold no reference output, so OpenH264, and kodecs-h264 on the Baseline and Main ones, are
//! checked against FFmpeg, picture by picture matched by access unit. AMD's VA-API decoder agreed
//! with FFmpeg bit for bit on the captures OpenH264 differs on.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::OnceLock;

use kodecs_h264_harness::kodecs::Kodecs;
use kodecs_h264_harness::{Decoder, Error, Result, access_units, clip, in_main, in_scope};
use kodecs_h264_reference::ffmpeg::Ffmpeg;
use kodecs_h264_reference::fuzz::decode;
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

/// A decoded picture, its samples reduced to a digest, so the captures' 5 GB of pictures need
/// not stay in memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Picture {
	id: u64,
	size: (usize, usize),
	digest: u64,
}

/// A capture and FFmpeg's pictures of it, in output order and by access unit.
struct Capture {
	name: &'static str,
	stream: Vec<u8>,
	output: Vec<Picture>,
	pictures: Vec<Picture>,
}

/// `stream`'s pictures through `decoder`, by access unit.
fn pictures<D: Decoder>(decoder: Result<D>, stream: &[u8]) -> Result<Vec<Picture>> {
	let mut pictures = output(decoder, stream)?;
	pictures.sort_by_key(|picture| picture.id);
	Ok(pictures)
}

/// `stream`'s pictures through `decoder`, in output order.
fn output<D: Decoder>(decoder: Result<D>, stream: &[u8]) -> Result<Vec<Picture>> {
	Ok(decode(&mut decoder?, stream)?
		.into_iter()
		.map(|picture| {
			let mut digest = DefaultHasher::new();
			picture.i420.hash(&mut digest);
			Picture {
				id: picture.id,
				size: picture.size,
				digest: digest.finish(),
			}
		})
		.collect())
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
				let output = output(Ffmpeg::strict(), &stream).unwrap_or_else(|err| panic!("{name}: FFmpeg: {err}"));
				let mut pictures = output.clone();
				pictures.sort_by_key(|picture| picture.id);
				Capture {
					name,
					stream,
					output,
					pictures,
				}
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
		"{} captures:
{}",
		failures.len(),
		failures.join(
			"
"
		)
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

/// OpenH264 decodes FFmpeg's pictures from every capture outside `OPENH264_FAILS`, and from each
/// inside it the same pictures with some samples differing, so the list stays exact. Any other
/// failure, such as an error the benches would panic on, fails every capture.
#[test]
fn openh264() {
	check_all(|capture| {
		let pictures = pictures(OpenH264::new(), &capture.stream).map_err(|err| format!("OpenH264: {err}"))?;
		let same_pictures = pictures.len() == capture.pictures.len()
			&& pictures
				.iter()
				.zip(&capture.pictures)
				.all(|(ours, theirs)| (ours.id, ours.size) == (theirs.id, theirs.size));
		if !same_pictures {
			return Err(format!(
				"OpenH264 output {} pictures that are not FFmpeg's {}",
				pictures.len(),
				capture.pictures.len()
			));
		}
		let differs = pictures
			.iter()
			.zip(&capture.pictures)
			.find(|(ours, theirs)| ours.digest != theirs.digest);
		match (differs, OPENH264_FAILS.contains(&capture.name)) {
			(None, false) | (Some(_), true) => Ok(()),
			(None, true) => Err("OpenH264 matched FFmpeg, but is listed as failing".into()),
			(Some((picture, _)), false) => Err(format!("OpenH264 differs from FFmpeg on access unit {}", picture.id)),
		}
	});
}

/// kodecs-h264 decodes FFmpeg's pictures, in FFmpeg's output order, from every capture that
/// keeps to its tools ([`in_main`]), the ones the benches name Baseline or Main, and refuses
/// every other with `Unsupported`.
#[test]
fn kodecs() {
	check_all(|capture| {
		let main = in_main(&capture.stream);
		if main != (capture.name.contains("-baseline-") || capture.name.contains("-main-")) {
			return Err(format!("in_main is {main}, against the name"));
		}
		match (main, output(Ok(Kodecs::new()), &capture.stream)) {
			(true, Ok(pictures)) if pictures == capture.output => Ok(()),
			(true, Ok(pictures)) => {
				let differs = pictures
					.iter()
					.zip(&capture.output)
					.find(|(ours, theirs)| ours != theirs);
				Err(format!(
					"kodecs-h264 output {} pictures against FFmpeg's {}, first differing at {:?}",
					pictures.len(),
					capture.output.len(),
					differs.map(|(ours, _)| ours.id)
				))
			}
			(false, Err(Error::Decoder(err)))
				if err.downcast_ref::<kodecs_h264::Error>() == Some(&kodecs_h264::Error::Unsupported) =>
			{
				Ok(())
			}
			(false, Ok(_)) => Err("kodecs-h264 decoded it, though outside `in_main`".into()),
			(_, Err(err)) => Err(format!("kodecs-h264: {err}")),
		}
	});
}
