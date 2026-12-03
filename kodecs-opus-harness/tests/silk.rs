//! kodecs-opus's safe SILK port decodes SILK-only streams, clean and lost, at every output rate
//! and channel count, and RFC 8251's SILK-only vectors, bit for bit as C libopus 1.6.1 does.

use kodecs_opus::unstable::SilkOnlyDecoder;
use kodecs_opus_harness::stream::{Mode, SPECS};
use kodecs_opus_harness::{
	Decode, DecoderConfig, Diff, Error, Implementation, Mapping, Pattern, Version, decode, vectors,
};

/// The staged SILK-only decoder, driven as moq-audio drives a decoder.
struct Silk(SilkOnlyDecoder);

impl Silk {
	fn new(sample_rate: u32, channels: u8) -> Self {
		Self(SilkOnlyDecoder::new(sample_rate, channels).unwrap())
	}
}

impl Decode for Silk {
	fn decode(&mut self, packet: &[u8], pcm: &mut [f32]) -> Result<usize, Error> {
		self.0.decode_float(packet, pcm)
	}

	fn reset(&mut self) -> Result<(), Error> {
		// A full reset lands with the full decoder.
		Err(Error::Unimplemented)
	}
}

#[test]
fn streams_match_libopus() {
	let mut failures = Vec::new();
	let mut runs = 0;
	for spec in SPECS.iter().filter(|spec| spec.mode == Mode::Silk && !spec.encoder.dtx) {
		let stream = spec.reference();
		for channels in [1, 2] {
			for sample_rate in [8_000, 12_000, 16_000, 24_000, 48_000] {
				for pattern in [Pattern::Clean, Pattern::Single, Pattern::Burst, Pattern::Long] {
					let config = DecoderConfig {
						sample_rate,
						mapping: Mapping::family0(channels).unwrap(),
						gain: 0,
					};
					let mut reference = Implementation::Libopus(Version::V1_6_1).decoder(&config).unwrap();
					let expected = decode(reference.as_mut(), channels.into(), &stream.packets, pattern).unwrap();
					let mut ours = Silk::new(sample_rate, channels);
					match decode(&mut ours, channels.into(), &stream.packets, pattern) {
						Ok(actual) => {
							let diff = Diff::new(&expected, &actual);
							if !diff.exact() {
								failures.push(format!("{spec} to {channels}ch at {sample_rate} Hz {pattern}: {diff}"));
							}
						}
						Err(err) => {
							failures.push(format!("{spec} to {channels}ch at {sample_rate} Hz {pattern}: {err}"))
						}
					}
					runs += 1;
				}
			}
		}
	}
	// Four SILK specs without DTX, each at two channel counts, five rates, and four patterns.
	assert_eq!(runs, 160, "the harness's SILK streams changed");
	assert!(failures.is_empty(), "decodes differ:\n{}", failures.join("\n"));
}

#[test]
fn rfc8251_silk_vectors_match_libopus() {
	let mut failures = Vec::new();
	// Vectors 2 to 4 are SILK only, switching between mono and stereo.
	for number in 2..=4 {
		let packets = vectors::packets(number);
		for channels in [1, 2] {
			let expected = vectors::decode(Implementation::Libopus(Version::V1_6_1), number, channels).unwrap();
			match vectors::decode_with(&mut Silk::new(48_000, channels), channels.into(), &packets) {
				Ok(actual) => {
					let diff = Diff::new(&expected, &actual);
					if !diff.exact() {
						failures.push(format!("testvector{number:02} {channels}ch: {diff}"));
					}
				}
				Err(err) => failures.push(format!("testvector{number:02} {channels}ch: {err}")),
			}
		}
	}
	assert!(failures.is_empty(), "decodes differ:\n{}", failures.join("\n"));
}

/// A deterministic xorshift generator, so every run checks the same packets.
struct Rng(u32);

impl Rng {
	fn next(&mut self) -> u32 {
		self.0 ^= self.0 << 13;
		self.0 ^= self.0 >> 17;
		self.0 ^= self.0 << 5;
		self.0
	}

	fn below(&mut self, n: u32) -> u32 {
		self.next() % n
	}
}

/// Random SILK payloads, switching rate, channels, and duration from packet to packet, with
/// losses concealed in any whole number of 2.5 ms, decode as C libopus 1.6.1 decodes them.
///
/// Each packet is cut to the shortest length whose frames all decode without the leftover
/// bits that would code CELT redundancy, which the staged decoder refuses.
#[test]
fn random_packets_match_libopus() {
	let mut rng = Rng(0x5eed_1e55);
	let mut failures = Vec::new();
	let mut decoded = 0;
	for stream in 0..24 {
		let channels = 1 + rng.below(2) as u8;
		let sample_rate = [8_000, 12_000, 16_000, 24_000, 48_000][rng.below(5) as usize];
		let config = DecoderConfig {
			sample_rate,
			mapping: Mapping::family0(channels).unwrap(),
			gain: 0,
		};
		let mut reference = Implementation::Libopus(Version::V1_6_1).decoder(&config).unwrap();
		let mut ours = SilkOnlyDecoder::new(sample_rate, channels).unwrap();
		let mut expected = vec![0.0; kodecs_opus_harness::MAX_FRAME * usize::from(channels)];
		let mut actual = expected.clone();
		let mut last = None;
		for index in 0..150 {
			let lost = rng.below(8) == 0;
			let packet = if lost {
				Vec::new()
			} else {
				match random_packet(&mut rng, &ours, &mut actual) {
					Some(packet) => packet,
					None => continue,
				}
			};
			let room = match (lost, last) {
				(true, None) => continue,
				// The last packet's duration, as a jitter buffer conceals a whole packet.
				(true, Some(last)) if rng.below(2) == 0 => last,
				// Anything from 2.5 to 60 ms.
				(true, Some(_)) => (1 + rng.below(24) as usize) * sample_rate as usize / 400,
				(false, _) => kodecs_opus_harness::MAX_FRAME,
			} * usize::from(channels);
			let want = reference.decode(&packet, &mut expected[..room]);
			let got = ours.decode_float(&packet, &mut actual[..room]);
			let context = format!("stream {stream} ({channels}ch at {sample_rate} Hz) packet {index} {packet:02x?}");
			match (want, got) {
				(Ok(want), Ok(got)) if want == got => {
					let samples = got * usize::from(channels);
					let diff = Diff::new(&expected[..samples], &actual[..samples]);
					if !diff.exact() {
						failures.push(format!("{context}: {diff}"));
						break;
					}
					if !lost {
						last = Some(got);
					}
					decoded += 1;
				}
				// Both refuse the packet alike.
				(Err(want), Err(got)) if want == got => {}
				(want, got) => {
					failures.push(format!("{context}: libopus {want:?}, ours {got:?}"));
					break;
				}
			}
		}
	}
	assert!(decoded > 2000, "only {decoded} packets decoded");
	assert!(failures.is_empty(), "decodes differ:\n{}", failures.join("\n"));
}

/// A random SILK packet that `decoder` does not refuse as unimplemented, or `None` if no length
/// up to the limit does.
fn random_packet(rng: &mut Rng, decoder: &SilkOnlyDecoder, scratch: &mut [f32]) -> Option<Vec<u8>> {
	// A SILK configuration, mono or stereo, and frame count code 0 to 2.
	let toc = (rng.below(12) << 3 | rng.below(2) << 2 | rng.below(3)) as u8;
	let payload: Vec<u8> = (0..240).map(|_| rng.next() as u8).collect();
	for len in 2..=120 {
		let mut packet = vec![toc];
		match toc & 3 {
			// Two frames of `len` bytes each.
			1 => packet.extend_from_slice(&payload[..2 * len]),
			// Two frames, the first `len` bytes and the second 40.
			2 => {
				packet.push(len as u8);
				packet.extend_from_slice(&payload[..len + 40]);
			}
			_ => packet.extend_from_slice(&payload[..len]),
		}
		match decoder.clone().decode_float(&packet, scratch) {
			Err(Error::Unimplemented) => continue,
			_ => return Some(packet),
		}
	}
	None
}
