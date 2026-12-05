//! Every reference encoder on every raw source, its stream checked bit for bit in every decoder
//! that supports its profile: x264's against its own reconstruction, and OpenH264's, which exposes
//! none, against FFmpeg's pictures. This is the check every stream kodecs-h264 encodes will get,
//! proven first on encoders known to be right.

use std::sync::OnceLock;

use kodecs_h264_harness::encode::{self, Encoded, Settings};
use kodecs_h264_harness::kodecs::Kodecs;
use kodecs_h264_harness::source::{self, Source};
use kodecs_h264_harness::{Decoder, Encoder, Result, in_main, metrics};
use kodecs_h264_reference::x264::{self, Preset};
use kodecs_h264_reference::{ffmpeg::Ffmpeg, openh264, openh264::OpenH264};

/// Every source, read once for every test.
fn sources() -> &'static [Source] {
	static SOURCES: OnceLock<Vec<Source>> = OnceLock::new();
	SOURCES.get_or_init(|| {
		let names = source::sources();
		assert!(!names.is_empty(), "inputs.txt lists no sources");
		names
			.iter()
			.map(|name| Source::open(name).unwrap_or_else(|err| panic!("{name}: {err}")))
			.collect()
	})
}

fn settings(source: &Source, threads: usize) -> Settings {
	let frame = &source.frames[0];
	Settings {
		width: frame.width,
		height: frame.height,
		fps: source.fps,
		// A mid-range live bitrate: 2.5 Mbit/s at 720p, 5.6 at 1080p.
		bitrate: (frame.width * frame.height * 27 / 10) as u32,
		threads,
	}
}

/// Encodes `source`, then decodes the stream with each decoder that supports it, comparing each
/// picture with the encoder's reconstruction, or FFmpeg's picture where it has none. Returns
/// whether kodecs-h264's decoder was among them.
fn check(source: &Source, mut encoder: impl Encoder) -> Result<bool> {
	let encoded = encode::encode(&mut encoder, &source.frames)?;
	let want = match &encoded.reconstruction {
		Some(frames) => frames.clone(),
		None => encode::decode(&encoded, &mut Ffmpeg::strict()?)?,
	};
	// A stream the decoders agree on could still be garbage, such as one whose planes the
	// encoder read wrong; a sound encode at these rates is well above this.
	let quality = metrics::quality(&source.frames, &want);
	assert!(quality.psnr > 30.0, "{}: PSNR {:.2} dB", source.name, quality.psnr);

	let mut decoders: Vec<(&str, Box<dyn Decoder>)> = vec![
		("FFmpeg", Box::new(Ffmpeg::strict()?)),
		("OpenH264", Box::new(OpenH264::new()?)),
	];
	let kodecs = in_main(&encoded.stream);
	if kodecs {
		decoders.push(("kodecs-h264", Box::new(Kodecs::new())));
	}
	for (name, decoder) in &mut decoders {
		compare(&encoded, &want, decoder.as_mut())
			.map_err(|err| kodecs_h264_harness::Error::Decoder(format!("{}: {name}: {err}", source.name).into()))?;
	}
	Ok(kodecs)
}

fn compare(encoded: &Encoded, want: &[source::Frame], decoder: &mut dyn Decoder) -> Result<()> {
	encode::compare(want, &encode::decode(encoded, decoder)?)
}

/// x264 at each preset, Constrained Baseline, which kodecs-h264's decoder checks too.
#[test]
fn x264_baseline() {
	for source in sources() {
		for preset in [Preset::Ultrafast, Preset::Veryfast, Preset::Medium] {
			let config = x264::Config {
				preset,
				sliced: false,
				baseline: true,
				reconstruct: true,
			};
			let encoder = x264::Encoder::new(&settings(source, 1), config).unwrap();
			assert!(
				check(source, encoder).unwrap(),
				"{}: outside `in_main`",
				source.name
			);
		}
	}
}

/// x264 at each preset with its own tools (High profile), which kodecs-h264's decoder checks
/// only at `ultrafast`, the one preset that leaves out the 8x8 transform (`in_main`).
#[test]
fn x264_high() {
	for source in sources() {
		for preset in [Preset::Ultrafast, Preset::Veryfast, Preset::Medium] {
			let config = x264::Config {
				preset,
				sliced: false,
				baseline: false,
				reconstruct: true,
			};
			let encoder = x264::Encoder::new(&settings(source, 1), config).unwrap();
			assert_eq!(
				check(source, encoder).unwrap(),
				preset == Preset::Ultrafast,
				"{}: {preset:?} in `in_main`",
				source.name
			);
		}
	}
}

/// x264's threads, sliced (a slice each) and by frame (output held back a frame each), which
/// `encode::encode` must still collect in order.
#[test]
fn x264_threads() {
	for source in sources() {
		for sliced in [false, true] {
			let config = x264::Config {
				preset: Preset::Veryfast,
				sliced,
				baseline: true,
				reconstruct: true,
			};
			let encoder = x264::Encoder::new(&settings(source, 4), config).unwrap();
			assert!(
				check(source, encoder).unwrap(),
				"{}: outside `in_main`",
				source.name
			);
		}
	}
}

/// OpenH264 on one thread and on four, which codes four slices.
#[test]
fn openh264() {
	for source in sources() {
		for threads in [1, 4] {
			let encoder = openh264::Encoder::new(&settings(source, threads)).unwrap();
			assert!(
				check(source, encoder).unwrap(),
				"{}: outside `in_main`",
				source.name
			);
		}
	}
}
