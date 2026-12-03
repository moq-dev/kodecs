//! kodecs-opus's safe CELT decoder decodes every single-stream CELT-only stream and test
//! vector bit for bit as C libopus 1.6.1's `opus_multistream_decode_float` does, clean, lost,
//! and reset, at every output rate and channel count.

use kodecs_opus::Error;
use kodecs_opus::unstable::celt;
use kodecs_opus_harness::stream::{Mode, SPECS};
use kodecs_opus_harness::{Decode, DecoderConfig, Diff, Implementation, Mapping, Pattern, Version, decode, vectors};

const RATES: [u32; 5] = [48_000, 24_000, 16_000, 12_000, 8_000];

struct Safe(celt::Decoder);

impl Decode for Safe {
	fn decode(&mut self, packet: &[u8], pcm: &mut [f32]) -> Result<usize, Error> {
		self.0.decode_float(packet, pcm)
	}

	fn reset(&mut self) -> Result<(), Error> {
		self.0.reset();
		Ok(())
	}
}

fn decoders(sample_rate: u32, channels: u8) -> (Box<dyn Decode>, Safe) {
	let config = DecoderConfig {
		sample_rate,
		mapping: Mapping::family0(channels).unwrap(),
		gain: 0,
	};
	let reference = Implementation::Libopus(Version::V1_6_1).decoder(&config).unwrap();
	let ours = Safe(celt::Decoder::new(sample_rate, channels.into()).unwrap());
	(reference, ours)
}

/// Whether every packet that is not a loss codes CELT only.
fn celt_only(packets: &[Vec<u8>]) -> bool {
	packets
		.iter()
		.all(|packet| packet.is_empty() || Mode::of(packet) == Some(Mode::Celt))
}

#[test]
fn streams_match_libopus() {
	let mut failures = Vec::new();
	let mut checked = 0;
	for spec in SPECS {
		let stream = spec.reference();
		if stream.mapping.table.len() > 2 || !celt_only(&stream.packets) {
			continue;
		}
		checked += 1;
		for sample_rate in RATES {
			for channels in [1, 2] {
				for pattern in Pattern::ALL {
					let (mut reference, mut ours) = decoders(sample_rate, channels);
					let channels = usize::from(channels);
					let expected = decode(reference.as_mut(), channels, &stream.packets, pattern).unwrap();
					let actual = decode(&mut ours, channels, &stream.packets, pattern).unwrap();
					let diff = Diff::new(&expected, &actual);
					if !diff.exact() {
						failures.push(format!("{spec} {sample_rate} Hz {channels}ch {pattern}: {diff}"));
					}
				}
			}
		}
	}
	// celt-fb, celt-fb-stereo, celt-10ms, and celt-40ms at least.
	assert!(checked >= 4, "only {checked} streams code CELT only");
	assert!(failures.is_empty(), "decodes differ:\n{}", failures.join("\n"));
}

#[test]
fn vectors_match_libopus() {
	let mut failures = Vec::new();
	let mut checked = 0;
	for number in 1..=vectors::COUNT {
		let packets = vectors::packets(number);
		if !celt_only(&packets) {
			continue;
		}
		checked += 1;
		for channels in [1, 2] {
			let (mut reference, mut ours) = decoders(48_000, channels);
			let channels = usize::from(channels);
			let expected = vectors::decode_with(reference.as_mut(), channels, &packets).unwrap();
			let actual = vectors::decode_with(&mut ours, channels, &packets).unwrap();
			let diff = Diff::new(&expected, &actual);
			if !diff.exact() {
				failures.push(format!("testvector{number:02} {channels}ch: {diff}"));
			}
		}
	}
	assert!(checked > 0, "no vector codes CELT only");
	assert!(failures.is_empty(), "decodes differ:\n{}", failures.join("\n"));
}

/// The CELT frames of the vectors that mix modes, each decoded alone after a reset, since
/// the vectors are the only CELT frames another encoder produced.
#[test]
fn mixed_vector_frames_match_libopus() {
	let mut failures = Vec::new();
	for number in 1..=vectors::COUNT {
		let packets = vectors::packets(number);
		for channels in [1, 2] {
			let (mut reference, mut ours) = decoders(48_000, channels);
			let channels = usize::from(channels);
			let mut runs = packets
				.split(|packet| !packet.is_empty() && Mode::of(packet) != Some(Mode::Celt))
				.filter(|run| run.iter().any(|packet| !packet.is_empty()));
			for (run_index, run) in runs.by_ref().enumerate() {
				reference.reset().unwrap();
				ours.reset().unwrap();
				let expected = vectors::decode_with(reference.as_mut(), channels, run).unwrap();
				let actual = vectors::decode_with(&mut ours, channels, run).unwrap();
				let diff = Diff::new(&expected, &actual);
				if !diff.exact() {
					failures.push(format!("testvector{number:02} {channels}ch run {run_index}: {diff}"));
				}
			}
		}
	}
	assert!(failures.is_empty(), "decodes differ:\n{}", failures.join("\n"));
}

/// Random CELT payloads exercise codewords no encoder writes, such as invalid integers,
/// truncated frames, and extreme energies, with occasional losses between them.
#[test]
fn random_packets_match_libopus() {
	let mut rng = 0x2545_f491_4f6c_dd1du64;
	let mut next = move || {
		rng ^= rng << 13;
		rng ^= rng >> 7;
		rng ^= rng << 17;
		rng
	};
	let mut failures = Vec::new();
	for sample_rate in RATES {
		for channels in [1u8, 2] {
			let (mut reference, mut ours) = decoders(sample_rate, channels);
			let channels = usize::from(channels);
			let mut expected_pcm = vec![0.0f32; kodecs_opus_harness::MAX_FRAME * channels];
			let mut actual_pcm = expected_pcm.clone();
			let mut last = 0;
			for index in 0..2000 {
				let roll = next();
				let packet: Vec<u8> = if roll % 10 == 0 {
					Vec::new()
				} else {
					// A CELT config (16 to 31) with either channel count and any frame count code,
					// mostly short but sometimes up to the largest frame.
					let toc = ((16 + (roll >> 8) % 16) << 3) | (((roll >> 16) & 1) << 2) | ((roll >> 17) & 3);
					let len = (roll >> 24) as usize % if roll >> 40 & 7 == 0 { 1276 } else { 200 };
					std::iter::once(toc as u8)
						.chain((0..len).map(|_| next() as u8))
						.collect()
				};
				let room = if packet.is_empty() {
					last
				} else {
					kodecs_opus_harness::MAX_FRAME
				};
				if packet.is_empty() && room == 0 {
					continue;
				}
				let expected = reference.decode(&packet, &mut expected_pcm[..room * channels]);
				let actual = ours.decode(&packet, &mut actual_pcm[..room * channels]);
				if let Ok(samples) = expected
					&& !packet.is_empty()
				{
					last = samples;
				}
				let same = match (expected, actual) {
					(Ok(e), Ok(a)) => {
						e == a && Diff::new(&expected_pcm[..e * channels], &actual_pcm[..a * channels]).exact()
					}
					(e, a) => e == a,
				};
				if !same {
					failures.push(format!(
						"{sample_rate} Hz {channels}ch packet {index} ({packet:02x?}): {expected:?} vs {actual:?}"
					));
					break;
				}
			}
		}
	}
	assert!(failures.is_empty(), "decodes differ:\n{}", failures.join("\n"));
}
