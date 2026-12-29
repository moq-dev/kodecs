//! RFC 6716 LBRR against scalar libopus 1.6.1, including the carrier after each loss.
#![forbid(unsafe_code)]

use std::fmt;

use kodecs_opus::packet;
use kodecs_opus_harness::stream::{Mode, Source, Spec, self_delimited};
use kodecs_opus_harness::{
	Application, Decode, DecoderConfig, Diff, Encode, EncoderConfig, Error, Implementation, InbandFec, Mapping, Signal,
	Version,
};

const C: Implementation = Implementation::Libopus(Version::V1_6_1);
const RUST: Implementation = Implementation::KodecsOpus;
const POLICIES: [InbandFec; 3] = [InbandFec::Off, InbandFec::On, InbandFec::ExceptMusic];

fn spec(mode: Mode, channels: u8, ms: usize) -> Spec {
	let (sample_rate, bitrate, source, signal) = match mode {
		Mode::Silk => (
			16_000,
			if channels == 1 { 24_000 } else { 36_000 },
			Source::Speech,
			Signal::Voice,
		),
		Mode::Hybrid => (
			48_000,
			if channels == 1 { 40_000 } else { 56_000 },
			Source::Speech,
			Signal::Voice,
		),
		Mode::Celt => (48_000, 96_000, Source::Music, Signal::Music),
	};
	Spec {
		name: "fec",
		encoder: EncoderConfig {
			sample_rate,
			channels,
			application: Application::Voip,
			signal,
			dtx: false,
			bitrate,
		},
		frame: ms * sample_rate as usize / 1000,
		source,
		seconds: 1,
		mode,
	}
}

fn protect(encoder: &mut dyn Encode, policy: InbandFec, loss: u8) {
	encoder.set_inband_fec(policy).unwrap();
	encoder.set_packet_loss_perc(loss).unwrap();
}

fn encode(encoder: &mut dyn Encode, frame: &[f32]) -> Vec<u8> {
	let mut packet = vec![0; 1276 * 6];
	let size = encoder.encode(frame, &mut packet).unwrap();
	packet.truncate(size);
	packet
}

/// Encode `frame` with both, which must agree on its bytes and range.
#[track_caller]
fn encode_both(
	ours: &mut dyn Encode,
	reference: &mut dyn Encode,
	frame: &[f32],
	context: fmt::Arguments<'_>,
) -> Vec<u8> {
	let packet = encode(reference, frame);
	assert_eq!(encode(ours, frame), packet, "{context}");
	assert_eq!(ours.final_range(), reference.final_range(), "{context}");
	packet
}

/// The first `count` packets of `spec`, which both implementations encode alike with in-band FEC.
fn protected(spec: &Spec, policy: InbandFec, count: usize) -> Vec<Vec<u8>> {
	let mut ours = RUST.encoder(&spec.encoder).unwrap();
	let mut reference = C.encoder(&spec.encoder).unwrap();
	for encoder in [ours.as_mut(), reference.as_mut()] {
		protect(encoder, policy, 15);
	}
	spec.pcm()
		.chunks_exact(spec.frame * usize::from(spec.encoder.channels))
		.take(count)
		.enumerate()
		.map(|(i, frame)| {
			let context = format_args!("{spec:?} {policy:?} packet {i}");
			encode_both(ours.as_mut(), reference.as_mut(), frame, context)
		})
		.collect()
}

/// Compare every sample and the range, even on a concealment path. libopus can
/// report a nonzero range after reading the flags of a carrier without LBRR.
struct Pair {
	ours: Box<dyn Decode>,
	reference: Box<dyn Decode>,
	channels: usize,
}

impl Pair {
	fn new(mapping: Mapping, sample_rate: u32, gain: i16) -> Self {
		let config = DecoderConfig {
			sample_rate,
			mapping,
			gain,
		};
		Self {
			ours: RUST.decoder(&config).unwrap(),
			reference: C.decoder(&config).unwrap(),
			channels: config.mapping.table.len(),
		}
	}

	/// Compare with C's single-stream decoder, whose FEC takes gaps shorter than the carrier.
	fn single(channels: u8, sample_rate: u32, gain: i16) -> Self {
		let reference = C
			.libopus()
			.unwrap()
			.single_decoder(sample_rate, channels, gain)
			.unwrap();
		Self {
			reference: Box::new(reference),
			..Self::new(Mapping::family0(channels).unwrap(), sample_rate, gain)
		}
	}

	#[track_caller]
	fn decode(&mut self, packet: &[u8], samples: usize, fec: bool, integer: bool) -> u32 {
		let len = self.channels * samples;
		if integer {
			let mut actual = vec![0; len];
			let mut expected = vec![0; len];
			let call = |decoder: &mut dyn Decode, pcm: &mut [i16]| {
				if fec {
					decoder.decode_fec_i16(packet, pcm)
				} else if packet.is_empty() {
					decoder.conceal_i16(pcm)
				} else {
					decoder.decode_i16(packet, pcm)
				}
			};
			assert_eq!(call(self.reference.as_mut(), &mut expected), Ok(samples));
			assert_eq!(call(self.ours.as_mut(), &mut actual), Ok(samples));
			let mismatch = actual.iter().zip(expected).position(|(&a, b)| a != b);
			assert_eq!(mismatch, None, "signed PCM, fec={fec}");
		} else {
			let mut actual = vec![0.; len];
			let mut expected = vec![0.; len];
			let call = |decoder: &mut dyn Decode, pcm: &mut [f32]| {
				if fec {
					decoder.decode_fec(packet, pcm)
				} else if packet.is_empty() {
					decoder.conceal(pcm)
				} else {
					decoder.decode(packet, pcm)
				}
			};
			assert_eq!(call(self.reference.as_mut(), &mut expected), Ok(samples));
			assert_eq!(call(self.ours.as_mut(), &mut actual), Ok(samples));
			let diff = Diff::new(&expected, &actual);
			assert!(diff.exact(), "float PCM, fec={fec}: {diff}");
		}
		let range = self.reference.final_range().unwrap();
		assert_eq!(self.ours.final_range(), Ok(range), "fec={fec}");
		range
	}
}

#[test]
fn policies_match_packets_ranges_and_pcm() {
	for channels in [1, 2] {
		for (mode, ms) in [
			(Mode::Silk, 10),
			(Mode::Silk, 20),
			(Mode::Silk, 40),
			(Mode::Silk, 60),
			(Mode::Hybrid, 10),
			(Mode::Hybrid, 20),
			(Mode::Hybrid, 60),
			(Mode::Celt, 5),
			(Mode::Celt, 20),
		] {
			let spec = spec(mode, channels, ms);
			let pcm = spec.pcm();
			for policy in POLICIES {
				let mut ours = RUST.encoder(&spec.encoder).unwrap();
				let mut reference = C.encoder(&spec.encoder).unwrap();
				for encoder in [ours.as_mut(), reference.as_mut()] {
					protect(encoder, policy, 15);
				}
				let mut decoder = Pair::new(Mapping::family0(channels).unwrap(), spec.encoder.sample_rate, 0);
				let mut lbrr = false;
				let expected_mode = if mode == Mode::Celt && ms >= 10 && policy == InbandFec::On {
					Mode::Hybrid
				} else {
					mode
				};
				for (i, input) in pcm.chunks_exact(spec.frame * channels as usize).take(12).enumerate() {
					let context = format_args!("{spec:?} {policy:?} packet {i}");
					let packet = encode_both(ours.as_mut(), reference.as_mut(), input, context);
					assert_eq!(Mode::of(&packet), Some(expected_mode), "{spec:?} {policy:?} packet {i}");
					assert_eq!(
						decoder.decode(&packet, spec.frame, false, false),
						reference.final_range().unwrap()
					);
					lbrr |= packet::has_lbrr(&packet).unwrap();
				}
				assert_eq!(
					lbrr,
					policy != InbandFec::Off && expected_mode != Mode::Celt,
					"{spec:?} {policy:?}"
				);
			}
		}
	}
}

#[test]
fn loss_thresholds_and_reset_match_libopus() {
	let spec = spec(Mode::Silk, 1, 20);
	let mut ours = RUST.encoder(&spec.encoder).unwrap();
	let mut reference = C.encoder(&spec.encoder).unwrap();
	let pcm = spec.pcm();
	for (rate, loss) in [
		(24_000, 10),
		(21_000, 10),
		(19_000, 5),
		(19_000, 6),
		(16_000, 25),
		(12_000, 100),
		(24_000, 1),
		(24_000, 0),
	] {
		for encoder in [ours.as_mut(), reference.as_mut()] {
			encoder.set_bitrate(rate).unwrap();
			protect(encoder, InbandFec::On, loss);
			assert_eq!(encoder.set_packet_loss_perc(101), Err(Error::BadArg));
			encoder.reset().unwrap();
		}
		for frame in pcm.chunks_exact(spec.frame).take(5) {
			let context = format_args!("{rate} {loss}");
			encode_both(ours.as_mut(), reference.as_mut(), frame, context);
		}
	}
}

fn carriers(mode: Mode, channels: u8, ms: usize) -> Vec<Vec<u8>> {
	let spec = spec(mode, channels, ms);
	let mut enc = C.encoder(&spec.encoder).unwrap();
	protect(enc.as_mut(), InbandFec::ExceptMusic, 15);
	let packets: Vec<_> = spec
		.pcm()
		.chunks_exact(spec.frame * channels as usize)
		.take(13)
		.map(|frame| encode(enc.as_mut(), frame))
		.collect();
	for packet in &packets {
		assert_eq!(Mode::of(packet), Some(mode), "{spec:?}");
		assert_eq!(packet[0] & 4 != 0, channels == 2, "{spec:?}");
	}
	for gap in [1, 2] {
		let has_lbrr = packets
			.iter()
			.skip(gap)
			.step_by(gap + 1)
			.any(|p| packet::has_lbrr(p).unwrap());
		assert_eq!(has_lbrr, mode != Mode::Celt, "{spec:?} gap {gap}");
	}
	packets
}

fn losses(mapping: Mapping, ms: usize, packets: &[Vec<u8>]) {
	for integer in [false, true] {
		// Alternate losses, then lose two consecutive packets at a time.
		// Decode each carrier too, checking state after every recovery.
		for gap in [1, 2] {
			let mut pair = Pair::new(mapping.clone(), 48_000, 18 * 256);
			for packet in packets.iter().skip(gap).step_by(gap + 1) {
				pair.decode(packet, gap * ms * 48, true, integer);
				pair.decode(packet, ms * 48, false, integer);
			}
		}
	}
}

#[test]
fn alternating_and_burst_losses_match_libopus() {
	for ms in [10, 20, 40, 60] {
		// libopus's surround encoder forces coupled streams to CELT. Frame
		// the streams ourselves to cover coupled SILK + independent fallback.
		let coupled = carriers(Mode::Silk, 2, ms);
		let mapping = Mapping {
			streams: 2,
			coupled: 1,
			table: vec![0, 2, 1, 255],
		};
		for mode in [Mode::Silk, Mode::Hybrid, Mode::Celt] {
			let mono = carriers(mode, 1, ms);
			losses(Mapping::family0(1).unwrap(), ms, &mono);
			losses(Mapping::family0(2).unwrap(), ms, &carriers(mode, 2, ms));
			let multi: Vec<_> = coupled
				.iter()
				.zip(&mono)
				.map(|(first, last)| {
					let mut packet = self_delimited(first);
					packet.extend_from_slice(last);
					packet
				})
				.collect();
			losses(mapping.clone(), ms, &multi);
			let mut pair = Pair::new(mapping.clone(), 48_000, 0);
			let mut short = vec![0.; ms * 24 * pair.channels];
			for decoder in [&mut pair.ours, &mut pair.reference] {
				assert_eq!(decoder.decode_fec(&multi[0], &mut short), Err(Error::BufferTooSmall));
			}
		}
	}
}

#[test]
fn no_lbrr_still_reads_the_silk_flags() {
	for mode in [Mode::Silk, Mode::Hybrid] {
		let spec = spec(mode, 1, 20);
		let mut enc = C.encoder(&spec.encoder).unwrap();
		let mut pair = Pair::new(Mapping::family0(1).unwrap(), 48_000, 24 * 256);
		for (i, input) in spec.pcm().chunks_exact(spec.frame).take(8).enumerate() {
			let packet = encode(enc.as_mut(), input);
			assert_eq!(Mode::of(&packet), Some(mode));
			assert!(!packet::has_lbrr(&packet).unwrap());
			let range = pair.decode(&packet, 960, true, i % 2 == 0);
			assert_ne!(range, 0);
			pair.decode(&packet, 960, false, true);
		}
	}
}

#[test]
fn plc_after_transition_does_not_discard_the_next_lbrr() {
	// Request CELT after SILK. The transition packet is still SILK but
	// carries a CELT tail, so a separate PLC call conceals using CELT.
	let spec = spec(Mode::Silk, 1, 20);
	let mut enc = C.encoder(&spec.encoder).unwrap();
	let pcm = spec.pcm();
	let mut packets = pcm.chunks_exact(spec.frame);
	let mut pair = Pair::new(Mapping::family0(1).unwrap(), 48_000, 0);
	for input in packets.by_ref().take(5) {
		pair.decode(&encode(enc.as_mut(), input), 960, false, false);
	}
	enc.set_signal(Signal::Music).unwrap();
	enc.set_bitrate(64_000).unwrap();
	let transition = encode(enc.as_mut(), packets.next().unwrap());
	assert_eq!(Mode::of(&transition), Some(Mode::Silk));
	pair.decode(&transition, 960, false, false);
	pair.decode(&[], 960, false, false);
	enc.set_signal(Signal::Voice).unwrap();
	enc.set_bitrate(24_000).unwrap();
	protect(enc.as_mut(), InbandFec::On, 10);
	let carrier = packets.take(3).map(|input| encode(enc.as_mut(), input)).last().unwrap();
	assert!(packet::has_lbrr(&carrier).unwrap());
	assert_ne!(pair.decode(&carrier, 960, true, false), 0);
	pair.decode(&carrier, 960, false, false);
}

#[test]
fn audio_application_matches_libopus() {
	// The bitrates code speech as SILK or Hybrid and music as CELT, so protecting music
	// takes a switch to Hybrid, which only `InbandFec::On` makes. `Signal::Auto` leaves
	// telling them apart to the encoder's analysis.
	for channels in [1, 2] {
		for mode in [Mode::Silk, Mode::Hybrid, Mode::Celt] {
			let mut spec = spec(mode, channels, 20);
			spec.encoder.application = Application::Audio;
			for signal in [spec.encoder.signal, Signal::Auto] {
				spec.encoder.signal = signal;
				for policy in [InbandFec::On, InbandFec::ExceptMusic] {
					let packets = protected(&spec, policy, 50);
					let expected = if mode == Mode::Celt && policy == InbandFec::On {
						Mode::Hybrid
					} else {
						mode
					};
					// The analysis takes up to 0.6 s to settle on music.
					let settled = &packets[35..];
					for packet in settled {
						assert_eq!(Mode::of(packet), Some(expected), "{spec:?} {policy:?}");
					}
					let lbrr = settled.iter().any(|p| packet::has_lbrr(p).unwrap());
					assert_eq!(lbrr, expected != Mode::Celt, "{spec:?} {policy:?}");
					losses(Mapping::family0(channels).unwrap(), 20, &packets);
				}
			}
		}
	}
}

#[test]
fn dtx_losses_match_libopus() {
	for application in [Application::Voip, Application::Audio] {
		for mode in [Mode::Silk, Mode::Hybrid] {
			for (channels, ms) in [(1, 20), (2, 20), (1, 60)] {
				let mut spec = spec(mode, channels, ms);
				spec.encoder.application = application;
				spec.encoder.dtx = true;
				// The speech pauses from 2 to 3 s.
				spec.seconds = 4;
				let packets = protected(&spec, InbandFec::On, usize::MAX);
				// Losing either half of the packets puts the start and end of the pause on
				// both sides of a loss: a DTX carrier after lost speech, and the reverse.
				for packets in [&packets[..], &packets[1..]] {
					let carriers = || packets.iter().skip(1).step_by(2);
					let dtx = |p: &&Vec<u8>| packet::frame_sizes(p).unwrap().iter().all(|&size| size <= 1);
					let first = carriers().position(|p| dtx(&p));
					let first = first.unwrap_or_else(|| panic!("{spec:?} never went to DTX"));
					for mut side in [
						carriers().take(first).collect::<Vec<_>>(),
						carriers().skip(first).collect(),
					] {
						side.retain(|p| packet::has_lbrr(p).unwrap());
						assert!(!side.is_empty(), "{spec:?} lacks LBRR around DTX");
					}
					losses(Mapping::family0(channels).unwrap(), ms, packets);
				}
			}
		}
	}
}

#[test]
fn gaps_shorter_than_the_carrier_match_libopus() {
	// Each carrier's Opus frames: SILK codes up to 60 ms at once, Hybrid up to 20 ms.
	for (mode, ms, frame_ms) in [
		(Mode::Silk, 40, 40),
		(Mode::Silk, 60, 60),
		(Mode::Silk, 80, 40),
		(Mode::Silk, 100, 20),
		(Mode::Silk, 120, 60),
		(Mode::Hybrid, 40, 20),
		(Mode::Hybrid, 60, 20),
	] {
		for channels in [1, 2] {
			let spec = spec(mode, channels, ms);
			let packets = protected(&spec, InbandFec::On, 8);
			for packet in &packets {
				assert_eq!(Mode::of(packet), Some(mode), "{spec:?}");
				assert_eq!(
					packet::samples_per_frame(packet, kodecs_opus::SampleRate::Hz48000),
					Some(frame_ms * 48),
					"{spec:?}"
				);
			}
			assert!(packets.iter().any(|p| packet::has_lbrr(p).unwrap()), "{spec:?}");
			for gap_ms in [20, 40, 60].into_iter().filter(|&gap| gap < ms) {
				for integer in [false, true] {
					let mut pair = Pair::single(channels, 48_000, 18 * 256);
					for packet in &packets {
						// Only a whole frame recovers, so a shorter gap is concealed. So is any
						// gap when the encoder ran out of bits and left the frame empty.
						let recovers = gap_ms >= frame_ms && packet::frame_sizes(packet).unwrap()[0] > 1;
						let range = pair.decode(packet, gap_ms * 48, true, integer);
						assert_eq!(range != 0, recovers, "{spec:?} gap {gap_ms}");
						pair.decode(packet, ms * 48, false, integer);
					}
				}
			}
			multistream_needs_room_for_the_carrier(ms, &packets);
		}
	}
}

/// Put an empty stream before each of `packets`. Neither implementation then recovers
/// less than the whole carrier, and refusing to leaves the decoder as it was.
fn multistream_needs_room_for_the_carrier(ms: usize, packets: &[Vec<u8>]) {
	let mapping = Mapping {
		streams: 2,
		coupled: 0,
		table: vec![0, 1],
	};
	let mut pair = Pair::new(mapping, 48_000, 0);
	for packet in packets {
		// As many frames (code 3, constant bitrate), self-delimited as 0 bytes each.
		let frames = packet::frame_sizes(packet).unwrap().len();
		let mut multi = vec![packet[0] | 3, frames as u8, 0];
		multi.extend_from_slice(packet);
		for decoder in [&mut pair.ours, &mut pair.reference] {
			let short = decoder.decode_fec(&multi, &mut [0.0; 960 * 2]);
			assert_eq!(short, Err(Error::BufferTooSmall));
			let short = decoder.decode_fec_i16(&multi, &mut [0; 960 * 2]);
			assert_eq!(short, Err(Error::BufferTooSmall));
		}
		pair.decode(&multi, ms * 48, true, false);
		pair.decode(&multi, ms * 48, false, false);
	}
}
