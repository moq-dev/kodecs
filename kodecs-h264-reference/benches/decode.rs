//! Each decoder over the same streams, on one thread, through `just bench -- -p kodecs-h264-reference`:
//! a few conformance streams, and every real camera and screen capture `kodecs_h264_harness::clip`
//! lists, 60 frames of 720p or 1080p live stream each. OpenH264 decodes a few samples of most
//! High captures wrong, as `tests/clips.rs` lists.
//!
//! A call decodes a whole stream, access unit by access unit, timing speed as swole times any
//! benchmark. It also records each picture's latency, from the call that fed its access unit's
//! last byte to the one that output it, which output reordering inflates:
//!
//! - `latency_ns`, the mean, by wall clock;
//! - `latency_max_ns`, the worst;
//! - `delay_units_max`, the most access units fed after a picture's own before it came out,
//!   which wall-clock noise never moves and, on a live stream, costs a frame interval each.

use std::time::Instant;

use kodecs_h264_harness::kodecs::Kodecs;
use kodecs_h264_harness::{AccessUnits, Decoder, access_units, clip};
use kodecs_h264_reference::{ffmpeg::Ffmpeg, openh264::OpenH264};
use swole::{Counter, bench};

/// Conformance streams every decoder here decodes bit for bit: Baseline CAVLC, Main CABAC
/// with B-frames and weighted prediction, and High, from QCIF to 720x480.
const CONFORMANCE: [&str; 6] = [
	"BA1_FT_C",
	"CI1_FT_B",
	"CABA2_Sony_E",
	"CAWP1_TOSHIBA_E",
	"HCAFR4_HHI_A",
	"MV1_BRCM_D",
];

/// The conformance streams, then the captures.
fn clips() -> Vec<&'static str> {
	CONFORMANCE.into_iter().chain(clip::captures()).collect()
}

/// The streams above that kodecs-h264 decodes: all but High profile's.
fn main_profile() -> Vec<&'static str> {
	let conformance = ["BA1_FT_C", "CI1_FT_B", "CABA2_Sony_E", "CAWP1_TOSHIBA_E"];
	clips()
		.into_iter()
		.filter(|name| conformance.contains(name) || name.contains("-baseline-") || name.contains("-main-"))
		.collect()
}

static LATENCY: Counter = Counter::new("latency_ns");
static LATENCY_MAX: Counter = Counter::new("latency_max_ns");
static DELAY_MAX: Counter = Counter::new("delay_units_max");

/// A stream and its access units.
struct Clip {
	stream: Vec<u8>,
	units: AccessUnits,
}

fn load(name: &str) -> Clip {
	let stream = clip::bitstream(name).unwrap_or_else(|err| panic!("reading {name}: {err}"));
	let units = access_units(&stream, true).unwrap_or_else(|err| panic!("splitting {name}: {err}"));
	Clip { stream, units }
}

/// Access units a call decodes.
fn units(name: &str) -> u64 {
	load(name).units.0.len() as u64
}

/// Decodes the clip whole, recording latency.
fn decode(mut decoder: impl Decoder, clip: &Clip) -> usize {
	let count = clip.units.0.len();
	let mut sent = Vec::with_capacity(count);
	let (mut pictures, mut total, mut worst, mut delay) = (0, 0, 0, 0);
	let mut receive = |decoder: &mut dyn Decoder, sent: &[Instant]| {
		while let Some(picture) = decoder.receive().expect("decodes") {
			let id = picture.id as usize;
			let latency = sent[id].elapsed().as_nanos() as u64;
			total += latency;
			worst = worst.max(latency);
			// The access units fed after this picture's own, before it came out.
			delay = delay.max(sent.len() - 1 - id);
			pictures += 1;
		}
	};

	for (id, au) in clip.units.iter(&clip.stream).enumerate() {
		sent.push(Instant::now());
		decoder.send(au, id as u64).expect("decodes");
		receive(&mut decoder, &sent);
	}
	decoder.flush().expect("flushes");
	// Pictures only the end of the stream released waited for every unit after their own.
	receive(&mut decoder, &sent);

	LATENCY.add(total / pictures.max(1) as u64);
	LATENCY_MAX.add(worst);
	DELAY_MAX.add(delay as u64);
	pictures
}

#[bench(args = main_profile(), setup = load, items = units)]
fn kodecs(clip: &Clip) -> usize {
	decode(Kodecs::new(), clip)
}

#[bench(args = clips(), setup = load, items = units)]
fn openh264(clip: &Clip) -> usize {
	decode(OpenH264::new().expect("OpenH264 opens"), clip)
}

#[bench(args = clips(), setup = load, items = units)]
fn ffmpeg(clip: &Clip) -> usize {
	decode(Ffmpeg::new().expect("FFmpeg opens"), clip)
}

fn main() {
	swole::main();
}
