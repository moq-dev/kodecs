//! `kodecs-h264`'s decoder over the conformance streams and real camera and screen captures, on
//! one thread, through `just bench -- -p kodecs-h264-harness --bench decode` or
//! `swole sim -- -p kodecs-h264-harness --bench decode`.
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
//! `kodecs` takes whole access units, so their last byte arrives with the whole unit and the
//! latency is the unit's whole decode. `kodecs_packets` feeds each unit in 1200-byte pieces, as
//! an RTP stream arrives, decoding the macroblocks each piece completes as it comes: its latency
//! is what the piece holding the last byte leaves to decode. The `baseline-1080p-slices` captures
//! code many slices a picture, and the rest one.
//!
//! OpenH264 and FFmpeg decode the same streams in `kodecs-h264-reference/benches/decode.rs`.

use kodecs_h264_harness::decode_bench::{self, Clip, Latency, LatencySummary, PACKET};
use kodecs_h264_harness::kodecs::{Kodecs, Packet};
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
fn kodecs(clip: &Clip) -> usize {
	record(decode_bench::decode(Kodecs::new(), clip))
}

#[bench(args = decode_bench::clips(), setup = decode_bench::load, items = decode_bench::units)]
fn kodecs_packets(clip: &Clip) -> usize {
	let mut decoder = Kodecs::new();
	let mut latency = Latency::default();
	for (id, au) in clip.access_units().enumerate() {
		decoder
			.send_packets(au, id as u64, PACKET, |packet| match packet {
				Packet::Last => latency.mark_sent(),
				Packet::Picture(picture) => latency.record(picture.id),
			})
			.expect("decodes");
	}
	record(latency.finish(&mut decoder))
}

fn main() {
	// `just test`'s `swole test -- --benches` runs this target too, with neither `--bench` (which
	// `cargo bench` passes) nor the variables `swole` sets, and without `inputs/h264-clips.txt`
	// staged in the test sandbox.
	let runner = ["SWOLE_LIST", "SWOLE_BENCH"]
		.iter()
		.any(|var| std::env::var_os(var).is_some());
	if runner || std::env::args().any(|arg| arg == "--bench") {
		swole::main();
	}
}
