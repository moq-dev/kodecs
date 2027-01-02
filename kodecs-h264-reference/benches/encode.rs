//! Each encoder `kodecs_h264_reference::lineup` compares on each 1080p raw source, through
//! `just bench -- -p kodecs-h264-reference --features encode-bench --bench encode` after `just
//! fetch` has downloaded the raw sources once (`just bench` fetches only Nightly's): live, x264
//! and OpenH264 on one thread, and on every core the host has, x264 with sliced threads
//! (`zerolatency`'s default, rows of their own since they trade compression for latency), with
//! threads by frame at `veryfast`, and OpenH264 with a slice a thread, on up to the four threads
//! it supports; the live stream's pictures at a fixed QP, each encoder `lineup::Mode::LiveQp`
//! compares, kodecs-h264 among them, on one thread (rows named `<codec>-qp`); and every picture
//! intra, each encoder `lineup::Mode::Intra` compares, on one thread (rows named
//! `<codec>-intra`). Compression, which is deterministic
//! per build, is `just compression`'s.
//!
//! Separate `-variable-6000k-<N>ref` rows time kodecs-h264 with its one-second rate buffer
//! at the upper 1080p bitrate of `just compression speed`, with the same second IDR halfway.
//! Each profile runs with one and four references on 1, 2, 4 and 8 threads.
//!
//! A call encodes a source whole at its matched mode's third rung or the variable rate, timing frames per second as swole
//! times any benchmark. It also records each frame's latency from the call that fed it:
//!
//! - `latency_first_ns`, the mean to its access unit's first byte;
//! - `latency_last_ns`, the mean to its last byte;
//! - `latency_max_ns`, the worst to its last byte;
//! - `delay_frames_max`, the most frames fed after a frame's own before its last byte came out,
//!   which wall-clock noise never moves and, on a live stream, costs a frame interval each.

use std::fmt;
use std::num::NonZeroUsize;
use std::time::Instant;

use kodecs_h264::encode::Profile;
use kodecs_h264_harness::source::{self, Source};
use kodecs_h264_harness::{Encoder, kodecs};
use kodecs_h264_reference::lineup::{self, Codec, Mode, PRESETS, PROFILES, REFERENCES, Threads};
use kodecs_h264_reference::openh264;
use kodecs_h264_reference::x264::Preset;
use swole::{Counter, Peak, bench};

/// The upper 1080p rung of `just compression speed`.
const BITRATE: u32 = 6_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Run {
	Matched(Codec, Mode, Threads),
	Variable(Profile, u8, NonZeroUsize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Case {
	run: Run,
	source: String,
}

impl fmt::Display for Case {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self.run {
			Run::Matched(codec, mode, threads) => {
				let mode = match mode {
					Mode::Live => "",
					Mode::LiveQp => "-qp",
					Mode::Intra => "-intra",
				};
				write!(f, "{codec}{mode}/{}/{threads}", self.source)
			}
			Run::Variable(profile, refs, threads) => write!(
				f,
				"{}-variable-{}k-{refs}ref/{}/{threads}",
				Codec::Kodecs(profile),
				BITRATE / 1000,
				self.source
			),
		}
	}
}

fn cases() -> Vec<Case> {
	let mut cases = Vec::new();
	// 720p would repeat what 1080p says at a cost swole multiplies by every pass it measures.
	for source in source::sources().into_iter().filter(|name| name.ends_with("-1080p")) {
		let mut add = |codec, mode, threads| {
			cases.push(Case {
				run: Run::Matched(codec, mode, threads),
				source: source.clone(),
			})
		};
		let x264 = |preset, sliced| Codec::X264 {
			preset,
			sliced,
			baseline: false,
		};
		for preset in PRESETS {
			add(x264(preset, false), Mode::Live, Threads::One);
			add(x264(preset, true), Mode::Live, Threads::All);
		}
		add(x264(Preset::Veryfast, false), Mode::Live, Threads::All);
		add(Codec::OpenH264, Mode::Live, Threads::One);
		add(Codec::OpenH264, Mode::Live, Threads::AtMost(openh264::MAX_THREADS));
		for mode in [Mode::LiveQp, Mode::Intra] {
			for (codec, threads) in mode.codecs() {
				add(codec, mode, threads);
			}
		}
		for profile in PROFILES {
			for refs in REFERENCES {
				for threads in [1, 2, 4, 8] {
					cases.push(Case {
						run: Run::Variable(profile, refs, NonZeroUsize::new(threads).unwrap()),
						source: source.clone(),
					});
				}
			}
		}
	}
	cases
}

/// A source loaded for a case.
struct Loaded {
	run: Run,
	source: Source,
}

/// Every clip in inputs/h264-sources.txt has 60 frames. Swole asks for each
/// case's count even when listing cases, so check the length only at setup.
const FRAMES: usize = 60;

fn load(case: Case) -> Loaded {
	let source = Source::open(&case.source).unwrap_or_else(|err| panic!("reading {}: {err}", case.source));
	assert_eq!(source.frames.len(), FRAMES, "{}", case.source);
	Loaded { run: case.run, source }
}

static LATENCY_FIRST: Counter = Counter::new("latency_first_ns");
static LATENCY_LAST: Counter = Counter::new("latency_last_ns");
static LATENCY_MAX: Peak = Peak::new("latency_max_ns");
static DELAY_MAX: Peak = Peak::new("delay_frames_max");

#[bench(args = cases(), setup = load, items = |_| FRAMES as u64)]
fn speed(loaded: &Loaded) -> usize {
	let source = &loaded.source;
	let frames = &source.frames;
	let (mut encoder, key): (Box<dyn Encoder>, _) = match loaded.run {
		Run::Matched(codec, mode, threads) => {
			let settings = lineup::settings(source, mode, mode.rungs(source)[2], threads);
			(codec.open(&settings).expect("encoder opens"), None)
		}
		Run::Variable(profile, refs, threads) => {
			let config = lineup::variable(source, profile, refs, BITRATE, threads);
			(
				Box::new(kodecs::Encoder::with_config(config).expect("encoder opens")),
				Some(frames.len() / 2),
			)
		}
	};
	let mut sent: Vec<Instant> = Vec::with_capacity(frames.len());
	let mut started = vec![false; frames.len()];
	let (mut first, mut last, mut worst, mut delay, mut units) = (0, 0, 0, 0, 0);
	let mut receive = |encoder: &mut dyn Encoder, sent: &[Instant]| {
		while let Some(chunk) = encoder.receive().expect("encodes") {
			let id = chunk.id as usize;
			let latency = sent[id].elapsed().as_nanos() as u64;
			if !std::mem::replace(&mut started[id], true) {
				first += latency;
			}
			if chunk.last {
				last += latency;
				worst = worst.max(latency);
				// The frames fed after this one's, before its last byte came out.
				delay = delay.max(sent.len() - 1 - id);
				units += 1;
			}
		}
	};
	for (id, frame) in frames.iter().enumerate() {
		sent.push(Instant::now());
		encoder
			.send(&frame.picture(id as u64), key == Some(id))
			.expect("encodes");
		receive(encoder.as_mut(), &sent);
	}
	encoder.flush().expect("flushes");
	receive(encoder.as_mut(), &sent);

	assert_eq!(units, frames.len(), "one access unit per picture");
	let count = units as u64;
	LATENCY_FIRST.add(first / count);
	LATENCY_LAST.add(last / count);
	LATENCY_MAX.record(worst);
	DELAY_MAX.record(delay as u64);
	units
}

fn main() {
	// `just test`'s `cargo test --bench '*'` runs this target too, with neither `--bench` (which
	// `cargo bench` passes) nor the variables `swole` sets; coding every stream there would only
	// repeat the tests, slowly.
	let runner = ["SWOLE_LIST", "SWOLE_BENCH"]
		.iter()
		.any(|var| std::env::var_os(var).is_some());
	if runner || std::env::args().any(|arg| arg == "--bench") {
		swole::main();
	}
}
