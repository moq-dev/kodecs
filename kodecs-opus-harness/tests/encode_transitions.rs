//! Mode and bandwidth switches against C libopus 1.6.1, in packet buffers from ample to too small.
//!
//! A switch codes a redundant 5 ms CELT frame beside the SILK or hybrid one, when its buffer has
//! room. SILK codes first, against a target it may miss, so the redundant frame then shrinks to
//! what is left, or goes when nothing is, and SILK can even overrun the packet.

use kodecs_opus_harness::stream::{Mode, Source, Spec};
use kodecs_opus_harness::{
	Application, Decode, DecoderConfig, Diff, Encode, EncoderConfig, Implementation, InbandFec, Mapping, Signal,
	Version,
};

const C: Implementation = Implementation::Libopus(Version::V1_6_1);
const RUST: Implementation = Implementation::KodecsOpus;

/// A buffer no packet here fills.
const MAX: usize = 1276 * 6;

/// Both codecs' encoders and decoders, fed alike.
struct Pair {
	encoders: [Box<dyn Encode>; 2],
	decoders: [Box<dyn Decode>; 2],
	frame: usize,
	channels: usize,
	pcm: Vec<f32>,
	/// The next frame of `pcm`, which repeats.
	at: usize,
}

/// A packet both encoders coded.
struct Packet {
	mode: Mode,
	/// The TOC's configuration, which names the bandwidth and duration.
	config: u8,
	len: usize,
	/// SILK overran the packet, leaving an empty frame that asks the decoder to conceal.
	busted: bool,
}

impl Pair {
	/// `ms` frames of `source` at `sample_rate`, first coded as voice.
	fn new(sample_rate: u32, channels: u8, ms: usize, source: Source) -> Self {
		let encoder = EncoderConfig {
			sample_rate,
			channels,
			application: Application::Voip,
			signal: Signal::Voice,
			dtx: false,
			bitrate: 24_000,
		};
		let decoder = DecoderConfig {
			sample_rate,
			mapping: Mapping::family0(channels).unwrap(),
			gain: 0,
		};
		let frame = sample_rate as usize * ms / 1000;
		let spec = Spec {
			name: "transitions",
			encoder,
			frame,
			source,
			// Speech pauses in its third second, which SILK waits for to change bandwidth.
			seconds: 3,
			mode: Mode::Silk,
		};
		Self {
			encoders: [C, RUST].map(|codec| codec.encoder(&encoder).unwrap()),
			decoders: [C, RUST].map(|codec| codec.decoder(&decoder).unwrap()),
			frame,
			channels: channels.into(),
			pcm: spec.pcm(),
			at: 0,
		}
	}

	fn set(&mut self, signal: Signal, bitrate: u32) {
		for encoder in &mut self.encoders {
			encoder.set_signal(signal).unwrap();
			encoder.set_bitrate(bitrate).unwrap();
		}
	}

	/// Code the next frame into at most `room` bytes, comparing the packets, what they decode to,
	/// and every final range.
	#[track_caller]
	fn step(&mut self, room: usize, context: &str) -> Packet {
		let len = self.frame * self.channels;
		let frames = self.pcm.len() / len;
		let input = &self.pcm[self.at % frames * len..][..len];
		self.at += 1;
		let [expected, actual] = self.encoders.each_mut().map(|encoder| {
			let mut packet = vec![0; room];
			let len = encoder.encode(input, &mut packet).unwrap();
			packet.truncate(len);
			(packet, encoder.final_range().unwrap())
		});
		assert_eq!(actual, expected, "{context}: the packets differ");
		let (packet, range) = expected;

		let [expected, actual] = self.decoders.each_mut().map(|decoder| {
			let mut pcm = vec![0.0; len];
			assert_eq!(decoder.decode(&packet, &mut pcm), Ok(self.frame), "{context}");
			assert_eq!(decoder.final_range(), Ok(range), "{context}: a decoder's range differs");
			pcm
		});
		let diff = Diff::new(&expected, &actual);
		assert!(diff.exact(), "{context}: the output differs: {diff}");
		Packet {
			mode: Mode::of(&packet).unwrap(),
			config: packet[0] >> 3,
			len: packet.len(),
			busted: range == 0 && packet.len() == 2 && packet[1] == 0,
		}
	}
}

/// The bytes a `room` byte packet plans for a redundant frame, as libopus's
/// `compute_redundancy_bytes` does, or 0 when too few to be worth coding.
fn redundancy(room: usize, bitrate: u32, channels: u8, ms: usize) -> usize {
	let base = 40 * i64::from(channels) + 20;
	let frame_rate = 1000 / ms as i64;
	let bits = 8 * room as i64;
	let bitrate = i64::from(bitrate).min(bits * frame_rate);
	let target = 3 * (bitrate + base * (200 - frame_rate)) / 2 / 1600;
	let cap = ((bits - 2 * base) * 240 / (240 + 48_000 / frame_rate) + base) / 8;
	let size = target.min(cap);
	if size > 4 + 8 * i64::from(channels) {
		size.min(257) as usize
	} else {
		0
	}
}

/// What switches to CELT came to.
#[derive(Debug, Default)]
struct Switches {
	/// SILK overran a packet with no redundant frame planned.
	overran: usize,
	/// SILK overran a packet it had left room for a redundant frame in.
	overran_redundancy: usize,
	/// The packet filled its buffer, redundant frame included.
	full: usize,
}

/// Switch from `mode` to CELT and back in every buffer size from hopeless to ample.
///
/// The packet before each switch is large, so in-band FEC repeats a high-rate frame in the
/// switch's packet. SILK codes that ahead of its own rate control, which is what overruns.
fn switch_modes(mode: Mode, configs: [(u8, usize, u32, u32); 3]) -> Switches {
	let sample_rate = if mode == Mode::Silk { 16_000 } else { 48_000 };
	let mut switches = Switches::default();
	for (channels, ms, voice, music) in configs {
		for source in [Source::Speech, Source::Noise] {
			let mut pair = Pair::new(sample_rate, channels, ms, source);
			for encoder in &mut pair.encoders {
				encoder.set_inband_fec(InbandFec::ExceptMusic).unwrap();
				encoder.set_packet_loss_perc(20).unwrap();
			}
			for room in 8..140 {
				let context = format!("{mode:?}, {channels} channels, {ms} ms, {source:?}, {room} bytes");
				pair.set(Signal::Voice, voice);
				// Back from CELT in the small buffer too, then settle in a large one.
				for room in [room, MAX, MAX, MAX, MAX] {
					pair.step(room, &context);
				}
				pair.set(Signal::Music, music);
				// The first packet of a switch to CELT still codes the last mode. A buffer too small
				// for CELT's rate puts the switch off to the next packet.
				let packet = pair.step(room, &context);
				let switched = packet.mode != Mode::Celt && pair.step(MAX, &context).mode == Mode::Celt;
				if switched && packet.busted && redundancy(room, music, channels, ms) > 0 {
					switches.overran_redundancy += 1;
				} else if packet.busted {
					switches.overran += 1;
				} else if switched && packet.len == room {
					switches.full += 1;
				}
			}
		}
	}
	switches
}

#[test]
fn silk_to_celt_in_any_buffer() {
	let switches = switch_modes(
		Mode::Silk,
		[
			(1, 10, 24_000, 96_000),
			(1, 20, 24_000, 96_000),
			(2, 20, 40_000, 128_000),
		],
	);
	assert!(switches.overran > 0 && switches.full > 0, "{switches:?}");
}

#[test]
fn hybrid_to_celt_in_any_buffer() {
	let switches = switch_modes(
		Mode::Hybrid,
		[
			(1, 10, 40_000, 96_000),
			(1, 20, 40_000, 96_000),
			(2, 20, 56_000, 128_000),
		],
	);
	assert!(
		switches.overran > 0 && switches.overran_redundancy > 0 && switches.full > 0,
		"{switches:?}"
	);
}

/// Move SILK between narrowband and wideband, which it does by itself once its low-pass filter
/// has closed (`switch_ready`) and a packet's last frame lets it (`opus_can_switch`). The packet
/// before the change carries a redundant frame, unless the buffer or bitrate leaves too little
/// for one. Both must happen, and SILK then switches all the same.
fn switch_bandwidths(channels: u8, ms: usize, rooms: [usize; 5]) {
	let (mut with, mut without) = (0, 0);
	for low in [7_000, 4_000] {
		let mut pair = Pair::new(16_000, channels, ms, Source::Speech);
		for room in rooms {
			let mut last = None;
			// Past 60 ms, two frames share a packet, behind three bytes of header.
			let (share, frame_ms) = if ms > 60 { ((room - 3) / 2, ms / 2) } else { (room, ms) };
			for rate in [low, 20_000] {
				let bitrate = rate * u32::from(channels);
				let context = format!("{channels} channels, {ms} ms, {bitrate} b/s, {room} bytes");
				pair.set(Signal::Voice, bitrate);
				// The low-pass filter takes up to 5.12 s to close or open.
				for _ in 0..5_400 / ms {
					let packet = pair.step(room, &context);
					if let Some((config, size)) = last
						&& config != packet.config
					{
						*(if size > 0 { &mut with } else { &mut without }) += 1;
					}
					// What this packet would spend on a switch in the next.
					last = Some((packet.config, redundancy(share, bitrate, channels, frame_ms)));
				}
			}
		}
	}
	assert!(
		with > 0 && without > 0,
		"{with} with a redundant frame, {without} without"
	);
}

#[test]
fn bandwidth_switches_in_10_ms_packets() {
	switch_bandwidths(1, 10, [24, 30, 36, 60, MAX]);
}

#[test]
fn bandwidth_switches_in_20_ms_packets() {
	switch_bandwidths(1, 20, [36, 43, 46, 60, MAX]);
}

#[test]
fn bandwidth_switches_in_stereo_packets() {
	switch_bandwidths(2, 20, [50, 60, 70, 80, MAX]);
}

#[test]
fn bandwidth_switches_in_60_ms_packets() {
	switch_bandwidths(1, 60, [70, 80, 90, 110, MAX]);
}

/// Two 60 ms frames, only the second of which may switch.
#[test]
fn bandwidth_switches_in_120_ms_packets() {
	switch_bandwidths(1, 120, [140, 160, 180, 220, MAX]);
}
