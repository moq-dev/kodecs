//! Reference H.264 decoders (OpenH264 and FFmpeg) over the same streams as
//! `kodecs-h264-harness/benches/decode.rs`, on one thread, through
//! `just bench -- -p kodecs-h264-reference --bench decode`: a few conformance streams, and every
//! real camera and screen capture `kodecs_h264_harness::clip` lists, 60 frames of 720p or 1080p
//! live stream each. OpenH264 decodes a few samples of most High captures wrong, as
//! `tests/clips.rs` lists.
//!
//! A call decodes a whole stream, access unit by access unit, timing speed as swole times any
//! benchmark. It also records each picture's latency, from the call that fed its access unit's
//! last byte to the one that output it, which output reordering inflates:
//!
//! - `latency_ns`, the mean, by wall clock;
//! - `latency_max_ns`, the worst;
//! - `delay_units_max`, the most access units fed after a picture's own before it came out,
//!   which wall-clock noise never moves and, on a live stream, costs a frame interval each.
//!
//! OpenH264 and FFmpeg take whole access units, so their last byte arrives with the whole unit
//! and the latency is the unit's whole decode. `kodecs` and `kodecs_packets` live in
//! `kodecs-h264-harness/benches/decode.rs` so they stay pure Rust for `swole sim`.

use kodecs_h264_harness::decode_bench::{self, Clip, LatencySummary};
use kodecs_h264_reference::{ffmpeg::Ffmpeg, openh264::OpenH264};
use swole::{Counter, Peak, bench};

static LATENCY: Counter = Counter::new("latency_ns");
static LATENCY_MAX: Peak = Peak::new("latency_max_ns");
static DELAY_MAX: Peak = Peak::new("delay_units_max");

fn record(summary: LatencySummary) -> usize {
	LATENCY.add(summary.mean_ns);
	LATENCY_MAX.record(summary.max_ns);
	DELAY_MAX.record(summary.delay_units_max);
	summary.pictures
}

#[bench(args = decode_bench::clips(), setup = decode_bench::load, items = decode_bench::units)]
fn openh264(clip: &Clip) -> usize {
	record(decode_bench::decode(OpenH264::new().expect("OpenH264 opens"), clip))
}

#[bench(args = decode_bench::clips(), setup = decode_bench::load, items = decode_bench::units)]
fn ffmpeg(clip: &Clip) -> usize {
	record(decode_bench::decode(Ffmpeg::new().expect("FFmpeg opens"), clip))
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
