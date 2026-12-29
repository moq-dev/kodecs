//! Encode and decode every mode on native Rust and bare WebAssembly, and check that each codes
//! the same bits.
//!
//! The digests are C libopus 1.6.1's, which the test below codes again. The input takes only
//! integer and exact float arithmetic, since each target's `sin` rounds its own way.
#![forbid(unsafe_code)]

use kodecs_opus_harness::stream::{Mode, SPECS, Spec};
use kodecs_opus_harness::{Error, Implementation, MAX_FRAME, Pattern, decode};

/// Each stream of [`SPECS`] and the digest of all it codes.
const DIGESTS: [(&str, u64); 6] = [
	("silk-wb", 4_889_405_094_668_694_827),
	("silk-wb-stereo", 3_201_780_582_377_073_003),
	("silk-dtx", 13_064_429_956_537_385_350),
	("hybrid-fb", 5_076_367_304_986_710_081),
	("celt-fb-stereo", 2_568_288_316_706_128_339),
	("celt-10ms", 14_194_073_414_598_227_717),
];

/// FNV-1a.
struct Digest(u64);

impl Digest {
	fn add(&mut self, bytes: &[u8]) {
		for &byte in bytes {
			self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
		}
	}
}

/// A second of voiced syllables: a pitched triangle wave with its third and seventh harmonics,
/// over noise, falling silent for its third quarter.
fn signal(spec: &Spec) -> Vec<f32> {
	let rate = spec.encoder.sample_rate;
	let channels = usize::from(spec.encoder.channels);
	let mut seed = 0x9e37_79b9_u32;
	let mut phases = vec![0u32; channels];
	let mut out = Vec::with_capacity(rate as usize * channels);
	for index in 0..rate {
		let syllable = index / (rate / 8);
		let quiet = matches!(syllable, 4 | 5);
		for (channel, phase) in phases.iter_mut().enumerate() {
			let pitch = 110 + 17 * (syllable % 4) + 5 * channel as u32;
			*phase = phase.wrapping_add(u32::MAX / rate * pitch);
			let triangle = |harmonic: u32| {
				let wave = phase.wrapping_mul(harmonic) as i32;
				(wave >> 16).abs() as f32 / 32768.0 - 0.5
			};
			seed ^= seed << 13;
			seed ^= seed >> 17;
			seed ^= seed << 5;
			let noise = (seed >> 16) as f32 / 65536.0 - 0.5;
			let sample = 0.5 * triangle(1) + 0.25 * triangle(3) + 0.125 * triangle(7) + 0.03125 * noise;
			out.push(if quiet { 0.0 } else { sample });
		}
	}
	out
}

/// Digest every packet, range, and sample of `spec` coded from and to `f32` and `i16`, with
/// packets lost and concealed.
fn digest(implementation: Implementation, spec: &Spec) -> Result<u64, Error> {
	let mut digest = Digest(0xcbf2_9ce4_8422_2325);
	let pcm = signal(spec);
	let stream = spec.encode_pcm(implementation, &pcm)?;
	let coded = stream
		.packets
		.iter()
		.filter(|packet| Mode::of(packet) == Some(spec.mode));
	assert!(
		coded.count() * 2 > stream.packets.len(),
		"{spec} is not mostly {:?}",
		spec.mode
	);
	for (packet, range) in stream.packets.iter().zip(&stream.final_ranges) {
		digest.add(&(packet.len() as u32).to_le_bytes());
		digest.add(packet);
		digest.add(&range.to_le_bytes());
	}

	let mut encoder = implementation.encoder(&spec.encoder)?;
	let mut packet = vec![0; 1275 * 6];
	let channels = usize::from(spec.encoder.channels);
	let pcm: Vec<i16> = pcm.iter().map(|&sample| (sample * 32768.0) as i16).collect();
	let mut packets = Vec::new();
	for frame in pcm.chunks_exact(spec.frame * channels) {
		let len = encoder.encode_i16(frame, &mut packet)?;
		digest.add(&(len as u32).to_le_bytes());
		digest.add(&packet[..len]);
		packets.push(packet[..len].to_vec());
	}

	let config = stream.decoder(0);
	let mut decoder = implementation.decoder(&config)?;
	for sample in decode(&mut *decoder, &config, &stream.packets, Pattern::Single)? {
		digest.add(&sample.to_bits().to_le_bytes());
	}

	decoder.reset()?;
	let mut out = vec![0i16; MAX_FRAME * channels];
	let mut last = 0;
	for (index, packet) in packets.iter().enumerate() {
		if Pattern::Single.lost(index) {
			decoder.conceal_i16(&mut out[..last * channels])?;
		} else {
			last = decoder.decode_i16(packet, &mut out)?;
		}
		for sample in &out[..last * channels] {
			digest.add(&sample.to_le_bytes());
		}
		digest.add(&decoder.final_range()?.to_le_bytes());
	}
	Ok(digest.0)
}

fn check(implementation: Implementation) {
	let actual = DIGESTS.map(|(name, _)| {
		let spec = SPECS.iter().find(|spec| spec.name == name).unwrap();
		(name, digest(implementation, spec).unwrap())
	});
	assert_eq!(actual, DIGESTS, "{implementation}");
}

fn main() {
	check(Implementation::KodecsOpus);
}

#[cfg(test)]
mod test {
	use kodecs_opus_harness::{Implementation, Version};

	#[test]
	fn kodecs() {
		super::check(Implementation::KodecsOpus);
	}

	#[test]
	fn libopus() {
		super::check(Implementation::Libopus(Version::V1_6_1));
	}
}
