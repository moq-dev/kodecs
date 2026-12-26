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
//!
//! OpenH264 and FFmpeg take whole access units, so their last byte arrives with the whole unit
//! and the latency is the unit's whole decode. `kodecs` does the same, and `kodecs_packets`
//! feeds each unit in 1200-byte pieces, as an RTP stream arrives, decoding the macroblocks each
//! piece completes as it comes: its latency is what the piece holding the last byte leaves to
//! decode. The `baseline-1080p-slices` captures code many slices a picture, and the rest one.

use std::time::Instant;

use kodecs_h264_harness::kodecs::{Kodecs, Packet};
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

/// The bytes of the RTP packets `kodecs_packets` feeds, as the captures' slices are sized for.
const PACKET: usize = 1200;

/// Each picture's latency, from when its access unit's last byte was fed.
#[derive(Default)]
struct Latency {
	/// When each access unit's last byte was fed, by id.
	sent: Vec<Instant>,
	pictures: usize,
	total: u64,
	worst: u64,
	delay: usize,
}

impl Latency {
	/// Takes every picture `decoder` has ready.
	fn receive(&mut self, decoder: &mut dyn Decoder) {
		while let Some(picture) = decoder.receive().expect("decodes") {
			self.record(picture.id);
		}
	}

	/// Records the picture from access unit `id`, ready now.
	fn record(&mut self, id: u64) {
		let id = id as usize;
		// A picture ready before its unit's last byte, which only bytes after its last
		// macroblock follow, waited for nothing.
		let latency = self.sent.get(id).map_or(0, |sent| sent.elapsed().as_nanos() as u64);
		self.total += latency;
		self.worst = self.worst.max(latency);
		// The access units fed after this picture's own, before it came out.
		self.delay = self.delay.max(self.sent.len().saturating_sub(id + 1));
		self.pictures += 1;
	}

	/// Flushes `decoder` and records the counters, returning the pictures.
	fn finish(mut self, decoder: &mut dyn Decoder) -> usize {
		decoder.flush().expect("flushes");
		// Pictures only the end of the stream released waited for every unit after their own.
		self.receive(decoder);
		LATENCY.add(self.total / self.pictures.max(1) as u64);
		LATENCY_MAX.add(self.worst);
		DELAY_MAX.add(self.delay as u64);
		self.pictures
	}
}

/// Decodes the clip whole, recording latency.
fn decode(mut decoder: impl Decoder, clip: &Clip) -> usize {
	let mut latency = Latency::default();
	for (id, au) in clip.units.iter(&clip.stream).enumerate() {
		latency.sent.push(Instant::now());
		decoder.send(au, id as u64).expect("decodes");
		latency.receive(&mut decoder);
	}
	latency.finish(&mut decoder)
}

#[bench(args = clips(), setup = load, items = units)]
fn kodecs(clip: &Clip) -> usize {
	decode(Kodecs::new(), clip)
}

#[bench(args = clips(), setup = load, items = units)]
fn kodecs_packets(clip: &Clip) -> usize {
	let mut decoder = Kodecs::new();
	let mut latency = Latency::default();
	for (id, au) in clip.units.iter(&clip.stream).enumerate() {
		decoder
			.send_packets(au, id as u64, PACKET, |packet| match packet {
				Packet::Last => latency.sent.push(Instant::now()),
				Packet::Picture(picture) => latency.record(picture.id),
			})
			.expect("decodes");
	}
	latency.finish(&mut decoder)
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
