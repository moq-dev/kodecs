//! Differential checks of random payloads against C libopus 1.6.1.

use kodecs_opus_harness::{Decode, DecoderConfig, Diff, Implementation, Mapping, Version};

/// C libopus's decoder, and each kodecs-opus tier's.
type Decoders = (Box<dyn Decode>, [(Implementation, Box<dyn Decode>); 2]);

fn decoders(sample_rate: u32, channels: u8) -> Decoders {
	let config = DecoderConfig {
		sample_rate,
		mapping: Mapping::family0(channels).unwrap(),
		gain: 0,
	};
	let reference = Implementation::Libopus(Version::V1_6_1).decoder(&config).unwrap();
	let ours = Implementation::KODECS.map(|implementation| (implementation, implementation.decoder(&config).unwrap()));
	(reference, ours)
}

/// Random packets switch among modes and exercise codewords no encoder writes, such as invalid integers,
/// truncated frames, and extreme energies, with occasional losses between them. Both kodecs-opus
/// tiers decode them with C's output and final range, or fail alike.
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
	for sample_rate in [48_000, 24_000, 16_000, 12_000, 8_000] {
		for channels in [1u8, 2] {
			let (mut reference, mut ours) = decoders(sample_rate, channels);
			let channels = usize::from(channels);
			let mut expected_pcm = vec![0.0f32; kodecs_opus_harness::MAX_FRAME * channels];
			let mut actual_pcm = expected_pcm.clone();
			let mut last = 0;
			for index in 0..2000 {
				let roll = next();
				let packet: Vec<u8> = if roll.is_multiple_of(10) {
					Vec::new()
				} else {
					// Any Opus config, channel count, and frame count code,
					// mostly short but sometimes up to the largest frame.
					let toc = (roll >> 8) as u8;
					let len = (roll >> 24) as usize % if roll >> 40 & 7 == 0 { 1276 } else { 200 };
					std::iter::once(toc).chain((0..len).map(|_| next() as u8)).collect()
				};
				let room = if packet.is_empty() {
					if last > 0 && roll & 2 != 0 {
						// A loss can span a different duration than the previous packet.
						(1 + (roll >> 32) as usize % 48) * sample_rate as usize / 400
					} else {
						last
					}
				} else {
					kodecs_opus_harness::MAX_FRAME
				};
				if packet.is_empty() && room == 0 {
					continue;
				}
				let expected = reference.decode(&packet, &mut expected_pcm[..room * channels]);
				if let Ok(samples) = expected
					&& !packet.is_empty()
				{
					last = samples;
				}
				let mut diverged = false;
				for (implementation, decoder) in &mut ours {
					let actual = decoder.decode(&packet, &mut actual_pcm[..room * channels]);
					let same = match (expected, actual) {
						(Ok(e), Ok(a)) => {
							e == a
								&& Diff::new(&expected_pcm[..e * channels], &actual_pcm[..a * channels]).exact()
								&& reference.final_range() == decoder.final_range()
						}
						(e, a) => e == a,
					};
					if !same {
						failures.push(format!(
							"{sample_rate} Hz {channels}ch {implementation} packet {index} ({packet:02x?}): {expected:?} vs {actual:?}"
						));
						diverged = true;
					}
				}
				if diverged {
					break;
				}
			}
		}
	}
	assert!(failures.is_empty(), "decodes differ:\n{}", failures.join("\n"));
}
