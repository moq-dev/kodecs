//! Shared clip selection, loading, and latency measurement for the H.264 decode benchmarks.
//!
//! Both `kodecs-h264-harness/benches/decode.rs` (`kodecs`, `kodecs_packets`) and
//! `kodecs-h264-reference/benches/decode.rs` (`openh264`, `ffmpeg`) decode the same streams and
//! compute the same picture latency summary from this module, keeping `swole` out of
//! `kodecs-h264-harness`'s `[dependencies]`.

use std::time::Instant;

use crate::{AccessUnits, Decoder, access_units, clip};

/// Conformance streams every H.264 decoder benchmark decodes bit for bit: Baseline CAVLC, Main
/// CABAC with B-frames and weighted prediction, and High, from QCIF to 720x480.
pub const CONFORMANCE: [&str; 6] = [
	"BA1_FT_C",
	"CI1_FT_B",
	"CABA2_Sony_E",
	"CAWP1_TOSHIBA_E",
	"HCAFR4_HHI_A",
	"MV1_BRCM_D",
];

/// The bytes of the RTP packets `kodecs_packets` feeds, as the captures' slices are sized for.
pub const PACKET: usize = 1200;

/// The conformance streams, then the captures.
pub fn clips() -> Vec<&'static str> {
	CONFORMANCE.into_iter().chain(clip::captures()).collect()
}

/// A benchmark stream and its split access units.
pub struct Clip {
	/// Raw Annex B bitstream bytes.
	pub stream: Vec<u8>,
	/// Access unit byte boundaries inside [`stream`](Self::stream).
	pub units: AccessUnits,
}

impl Clip {
	/// Iterates over every Annex B access unit in this clip.
	pub fn access_units(&self) -> impl Iterator<Item = &[u8]> {
		self.units.iter(&self.stream)
	}
}

/// Loads clip `name` and splits it into access units.
///
/// # Panics
///
/// Panics if the clip is missing from the input cache or fails access-unit splitting.
pub fn load(name: &str) -> Clip {
	let stream = clip::bitstream(name).unwrap_or_else(|err| panic!("reading {name}: {err}"));
	let units = access_units(&stream, true).unwrap_or_else(|err| panic!("splitting {name}: {err}"));
	Clip { stream, units }
}

/// Access units a call decodes for clip `name`.
pub fn units(name: &str) -> u64 {
	load(name).units.0.len() as u64
}

/// Summary of picture decode latency over one clip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LatencySummary {
	/// Mean latency from an access unit's last byte to picture output, in nanoseconds.
	pub mean_ns: u64,
	/// Worst single-picture latency, in nanoseconds.
	pub max_ns: u64,
	/// Most access units fed after a picture's own before it came out.
	pub delay_units_max: u64,
	/// Total pictures output.
	pub pictures: usize,
}

/// Each picture's latency, from when its access unit's last byte was fed.
#[derive(Default)]
pub struct Latency {
	/// When each access unit's last byte was fed, by id.
	sent: Vec<Instant>,
	pictures: usize,
	total: u64,
	worst: u64,
	delay: usize,
}

impl Latency {
	/// Records that the next access unit's last byte was just fed.
	pub fn mark_sent(&mut self) {
		self.sent.push(Instant::now());
	}

	/// Takes every picture `decoder` has ready.
	pub fn receive(&mut self, decoder: &mut dyn Decoder) {
		while let Some(picture) = decoder.receive().expect("decodes") {
			self.record(picture.id);
		}
	}

	/// Records the picture from access unit `id`, ready now.
	pub fn record(&mut self, id: u64) {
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

	/// Flushes `decoder` and summarizes the recorded latencies.
	pub fn finish(mut self, decoder: &mut dyn Decoder) -> LatencySummary {
		decoder.flush().expect("flushes");
		// Pictures only the end of the stream released waited for every unit after their own.
		self.receive(decoder);
		LatencySummary {
			mean_ns: self.total / self.pictures.max(1) as u64,
			max_ns: self.worst,
			delay_units_max: self.delay as u64,
			pictures: self.pictures,
		}
	}
}

/// Decodes `clip` whole through `decoder`, returning its latency summary.
pub fn decode(mut decoder: impl Decoder, clip: &Clip) -> LatencySummary {
	let mut latency = Latency::default();
	for (id, au) in clip.access_units().enumerate() {
		latency.mark_sent();
		decoder.send(au, id as u64).expect("decodes");
		latency.receive(&mut decoder);
	}
	latency.finish(&mut decoder)
}

#[cfg(test)]
mod test {
	use std::collections::VecDeque;

	use super::*;
	use crate::{Picture, Plane, Result};

	#[derive(Default)]
	struct FakeDecoder {
		pending: VecDeque<u64>,
		ready: VecDeque<u64>,
		hold: usize,
	}

	impl Decoder for FakeDecoder {
		fn send(&mut self, _au: &[u8], id: u64) -> Result<()> {
			self.pending.push_back(id);
			while self.pending.len() > self.hold {
				self.ready.push_back(self.pending.pop_front().unwrap());
			}
			Ok(())
		}

		fn flush(&mut self) -> Result<()> {
			while let Some(id) = self.pending.pop_front() {
				self.ready.push_back(id);
			}
			Ok(())
		}

		fn receive(&mut self) -> Result<Option<Picture<'_>>> {
			let Some(id) = self.ready.pop_front() else {
				return Ok(None);
			};
			let plane = Plane { data: &[], stride: 0 };
			Ok(Some(Picture {
				id,
				width: 0,
				height: 0,
				planes: [plane, plane, plane],
			}))
		}
	}

	#[test]
	fn empty_clip_has_zero_summary() {
		let clip = Clip {
			stream: Vec::new(),
			units: AccessUnits(Vec::new()),
		};
		let summary = decode(FakeDecoder::default(), &clip);
		assert_eq!(
			summary,
			LatencySummary {
				mean_ns: 0,
				max_ns: 0,
				delay_units_max: 0,
				pictures: 0,
			}
		);
	}

	#[test]
	fn delay_tracks_reordering_and_early_output() {
		let mut latency = Latency::default();
		// Ready before its access unit's last byte was marked sent.
		latency.record(0);
		latency.mark_sent();
		assert_eq!(latency.delay, 0);
		assert_eq!(latency.worst, 0);

		let mut decoder = FakeDecoder {
			hold: 2,
			..Default::default()
		};
		for id in 1..=3 {
			latency.mark_sent();
			decoder.send(&[], id).unwrap();
			latency.receive(&mut decoder);
		}
		let summary = latency.finish(&mut decoder);
		assert_eq!(summary.pictures, 4);
		assert_eq!(summary.delay_units_max, 2);
		assert!(summary.mean_ns <= summary.max_ns);
	}
}
