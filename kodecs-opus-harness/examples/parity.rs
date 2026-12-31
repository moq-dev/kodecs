//! Encode and decode every mode, a multistream packet, and in-band FEC on native Rust and bare
//! WebAssembly, and check that each codes the same bits.
//!
//! The digests are C libopus 1.6.1's, which the test below codes again. The input takes only
//! integer and exact float arithmetic, since each target's `sin` rounds its own way.
#![forbid(unsafe_code)]

use kodecs_opus::Gain;
use kodecs_opus_harness::stream::{Mode, SPECS, Spec, self_delimited};
use kodecs_opus_harness::{DecoderConfig, Error, Implementation, InbandFec, MAX_FRAME, Mapping, Pattern, decode};

/// Each case, a stream of [`SPECS`] unless [`check`] names it, and the digest of all it codes.
const DIGESTS: [(&str, u64); 9] = [
	("silk-wb", 4_889_405_094_668_694_827),
	("silk-wb-stereo", 3_201_780_582_377_073_003),
	("silk-dtx", 13_064_429_956_537_385_350),
	("hybrid-fb", 5_076_367_304_986_710_081),
	("celt-fb-stereo", 2_568_288_316_706_128_339),
	("celt-10ms", 14_194_073_414_598_227_717),
	("multistream", 4_256_750_268_646_048_788),
	("fec-silk", 3_260_439_773_050_548_387),
	("fec-hybrid", 4_957_175_360_253_649_098),
];

/// FNV-1a.
struct Digest(u64);

impl Digest {
	const NEW: Self = Self(0xcbf2_9ce4_8422_2325);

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
	let mut digest = Digest::NEW;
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

/// Digest a coupled CELT stream, a SILK one, and a hybrid one in each packet, routed out of order
/// around a silent channel, with packets lost, into `f32` and `i16`.
fn multistream(implementation: Implementation) -> Result<u64, Error> {
	let mut streams = Vec::new();
	for name in ["celt-fb-stereo", "silk-wb", "hybrid-fb"] {
		let spec = spec(name);
		streams.push(spec.encode_pcm(implementation, &signal(spec))?.packets);
	}
	let packets: Vec<Vec<u8>> = (0..streams[0].len())
		.map(|index| {
			[
				self_delimited(&streams[0][index]),
				self_delimited(&streams[1][index]),
				streams[2][index].clone(),
			]
			.concat()
		})
		.collect();
	let config = DecoderConfig {
		sample_rate: 48_000,
		mapping: Mapping {
			streams: 3,
			coupled: 1,
			table: vec![3, 1, 255, 0, 2, 1],
		},
		gain: Gain::from_db(-3.3)?.q7_8(),
	};
	let channels = config.mapping.table.len();
	let mut digest = Digest::NEW;
	let mut decoder = implementation.decoder(&config)?;
	for sample in decode(&mut *decoder, &config, &packets, Pattern::Single)? {
		digest.add(&sample.to_bits().to_le_bytes());
	}
	decoder.reset()?;
	let mut out = vec![0i16; MAX_FRAME * channels];
	for packet in &packets {
		let samples = decoder.decode_i16(packet, &mut out)?;
		for sample in &out[..samples * channels] {
			digest.add(&sample.to_le_bytes());
		}
		digest.add(&decoder.final_range()?.to_le_bytes());
	}
	Ok(digest.0)
}

/// Digest `spec` coded with in-band FEC, every other packet lost and recovered from the next, into
/// `f32` and `i16`.
fn fec(implementation: Implementation, spec: &Spec) -> Result<u64, Error> {
	let channels = usize::from(spec.encoder.channels);
	let mut digest = Digest::NEW;
	let mut encoder = implementation.encoder(&spec.encoder)?;
	encoder.set_inband_fec(InbandFec::On)?;
	encoder.set_packet_loss_perc(20)?;
	let mut buffer = vec![0; 1275 * 6];
	let mut packets = Vec::new();
	for frame in signal(spec).chunks_exact(spec.frame * channels) {
		let len = encoder.encode(frame, &mut buffer)?;
		digest.add(&(len as u32).to_le_bytes());
		digest.add(&buffer[..len]);
		packets.push(buffer[..len].to_vec());
	}
	let carriers = || packets.iter().skip(1).step_by(2);
	assert!(
		carriers().any(|packet| kodecs_opus::packet::has_lbrr(packet) == Ok(true)),
		"{spec} carries no redundancy"
	);

	let config = DecoderConfig {
		sample_rate: 48_000,
		mapping: Mapping::family0(spec.encoder.channels)?,
		gain: Gain::from_db(6.0)?.q7_8(),
	};
	let gap = spec.frame * 48_000 / spec.encoder.sample_rate as usize;
	let mut decoder = implementation.decoder(&config)?;
	let mut floats = vec![0.0; gap * channels];
	let mut integers = vec![0; gap * channels];
	for packet in carriers() {
		for fec in [true, false] {
			let samples = if fec {
				decoder.decode_fec(packet, &mut floats)?
			} else {
				decoder.decode(packet, &mut floats)?
			};
			assert_eq!(samples, gap);
			for sample in &floats {
				digest.add(&sample.to_bits().to_le_bytes());
			}
			digest.add(&decoder.final_range()?.to_le_bytes());
		}
	}
	decoder.reset()?;
	for packet in carriers() {
		for fec in [true, false] {
			let samples = if fec {
				decoder.decode_fec_i16(packet, &mut integers)?
			} else {
				decoder.decode_i16(packet, &mut integers)?
			};
			assert_eq!(samples, gap);
			for sample in &integers {
				digest.add(&sample.to_le_bytes());
			}
			digest.add(&decoder.final_range()?.to_le_bytes());
		}
	}
	Ok(digest.0)
}

/// [`Gain::from_db`] rounds to the nearest step, ties away from zero, and rejects what no step is
/// near, however the target rounds floats.
fn check_gains() {
	for raw in i16::MIN..=i16::MAX {
		let db = |steps: f32| (f32::from(raw) + steps) / 256.0;
		let away = 0.5 * if raw < 0 { -1.0 } else { 1.0 };
		assert_eq!(Gain::from_db(db(0.0)), Ok(Gain::from_q7_8(raw)));
		assert_eq!(Gain::from_db(db(-away / 2.0)), Ok(Gain::from_q7_8(raw)));
		let next = raw.checked_add(if raw < 0 { -1 } else { 1 });
		assert_eq!(Gain::from_db(db(away)), next.map(Gain::from_q7_8).ok_or(Error::BadArg));
	}
	for db in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX, 128.0, -128.01] {
		assert_eq!(Gain::from_db(db), Err(Error::BadArg));
	}
}

fn spec(name: &str) -> &'static Spec {
	SPECS.iter().find(|spec| spec.name == name).unwrap()
}

fn check(implementation: Implementation) {
	let actual = DIGESTS.map(|(name, _)| {
		let digest = match name {
			"multistream" => multistream(implementation),
			"fec-silk" => fec(implementation, spec("silk-wb-stereo")),
			"fec-hybrid" => fec(implementation, spec("hybrid-fb")),
			_ => digest(implementation, spec(name)),
		};
		(name, digest.unwrap())
	});
	assert_eq!(actual, DIGESTS, "{implementation}");
}

fn main() {
	check_gains();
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
	fn gains() {
		super::check_gains();
	}

	#[test]
	fn libopus() {
		super::check(Implementation::Libopus(Version::V1_6_1));
	}
}
