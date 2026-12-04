//! The encoders `benches/encode.rs` and `examples/compression.rs` compare, and the settings
//! they hold each to: x264 at `ultrafast`, `veryfast`, and `medium`, each tuned `zerolatency`,
//! and OpenH264.

use std::fmt;
use std::thread::available_parallelism;

use kodecs_h264_harness::encode::Settings;
use kodecs_h264_harness::source::Source;
use kodecs_h264_harness::{Encoder, Result};

use crate::{openh264, x264};

/// An encoder and its configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
	/// x264 at a preset, with sliced threads (`zerolatency`'s default, which trades compression
	/// for latency) or threads by frame.
	X264 {
		/// The preset.
		preset: x264::Preset,
		/// Whether threads slice each frame rather than coding successive frames.
		sliced: bool,
	},
	/// OpenH264's real-time camera mode.
	OpenH264,
}

/// x264's presets, fastest first.
pub const PRESETS: [x264::Preset; 3] = [x264::Preset::Ultrafast, x264::Preset::Veryfast, x264::Preset::Medium];

/// What every compression row is measured against: x264 `medium` on one thread.
pub const ANCHOR: Codec = Codec::X264 {
	preset: x264::Preset::Medium,
	sliced: false,
};

impl fmt::Display for Codec {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::X264 { preset, sliced: false } => write!(f, "x264-{}", preset.name()),
			Self::X264 { preset, sliced: true } => write!(f, "x264-{}-sliced", preset.name()),
			Self::OpenH264 => write!(f, "openh264"),
		}
	}
}

impl Codec {
	/// Opens the encoder for `settings`, without its reconstruction.
	pub fn open(self, settings: &Settings) -> Result<Box<dyn Encoder>> {
		Ok(match self {
			Self::X264 { preset, sliced } => Box::new(x264::Encoder::new(
				settings,
				x264::Config {
					preset,
					sliced,
					baseline: false,
					reconstruct: false,
				},
			)?),
			Self::OpenH264 => Box::new(openh264::Encoder::new(settings)?),
		})
	}
}

/// One thread, or every core the host has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Threads {
	/// One thread, which codes the same stream on any host.
	One,
	/// A thread per core.
	All,
	/// A thread per core, up to this many.
	AtMost(usize),
}

impl Threads {
	/// How many.
	pub fn count(self) -> usize {
		match self {
			Self::One => 1,
			Self::All => available_parallelism().map_or(1, |n| n.get()),
			Self::AtMost(most) => Self::All.count().min(most),
		}
	}
}

impl fmt::Display for Threads {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::One => f.write_str("1"),
			Self::All => f.write_str("all"),
			Self::AtMost(_) => write!(f, "{}", self.count()),
		}
	}
}

/// The bitrates a source's curve takes, in bits per second per pixel of a frame: the camera's
/// from 1 to 5 Mbit/s at 720p; the screen's, whose mostly still text the encoders code in far
/// fewer bits, from 0.14 to 0.8, below where they stop spending what they are given; and the
/// slides', from 0.28 to 4.4, since a one-frame rate buffer starves x264's picture at each slide
/// change while OpenH264, which has none, overshoots, and lower rungs leave their curves no
/// quality in common.
///
/// # Panics
///
/// For a source of another kind, which needs a ladder of its own.
pub fn ladder(source: &Source) -> [f64; 4] {
	match source.name.split('-').next() {
		Some("camera") => [1.1, 1.9, 3.3, 5.4],
		Some("screen") => [0.15, 0.27, 0.48, 0.85],
		Some("slides") => [0.3, 0.8, 2.0, 4.8],
		_ => panic!("no bitrate ladder for {}", source.name),
	}
}

/// `source`'s settings at `rate` bits per second per pixel.
pub fn settings(source: &Source, rate: f64, threads: Threads) -> Settings {
	let frame = &source.frames[0];
	Settings {
		width: frame.width,
		height: frame.height,
		fps: source.fps,
		bitrate: (rate * (frame.width * frame.height) as f64) as u32,
		threads: threads.count(),
	}
}
