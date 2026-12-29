//! The same conformance checks run on native Rust and bare WebAssembly.
use kodecs_aac::{AdtsConfig, AdtsDecoder, Decoder, Layout, parse_adts};

pub struct Accuracy {
	pub frames: usize,
	pub rms: f64,
	pub peak: f64,
	pub rounded: f64,
}

pub enum Stream {
	Stereo,
	Surround,
	SingleRate,
	Ps,
}

pub fn check(stream: &[u8], floats: &[u8], quantized: &[u8], kind: Stream) -> Accuracy {
	// Start with the MP4 AudioSpecificConfig. Also check the equivalent
	// implicit, hierarchical and one-bit-short configurations where possible.
	let (rate, sync, extra): (_, &[u8], &[&[u8]]) = match kind {
		Stream::Stereo => (
			48000,
			&[0x13, 0x10, 0x56, 0xe5, 0x98],
			&[&[0x13, 0x10], &[0x2b, 0x11, 0x88, 0], &[0x2b, 0x11, 0x88]],
		),
		Stream::Ps => (
			32000,
			&[0x14, 0x08, 0x56, 0xe5, 0xad, 0x48],
			&[&[0x14, 0x08], &[0xec, 0x0a, 0x88, 0], &[0xec, 0x0a, 0x88]],
		),
		Stream::Surround => (48000, &[0x13, 0, 5, 0x8c, 1, 0, 1, 8, 0x80, 0, 0x56, 0xe5, 0x98], &[]),
		Stream::SingleRate => (
			48000,
			&[0x11, 0x90, 0x56, 0xe5, 0x98],
			&[&[0x29, 0x91, 0x88, 0], &[0x29, 0x91, 0x88]],
		),
	};
	// The PCE lists C, Ls, Rs, L, R, LFE. FFmpeg uses WAVE order and
	// the ISO file puts LFE before the final pair.
	let (ff, iso): (&[usize], &[usize]) = match kind {
		Stream::Surround => (&[2, 4, 5, 0, 1, 3], &[0, 1, 2, 4, 5, 3]),
		_ => (&[0, 1], &[0, 1]),
	};
	let channels = ff.len();
	let single = matches!(kind, Stream::SingleRate);
	let samples = if single { 1024 } else { 2048 };
	let mut reference = Decoder::new(sync).unwrap();
	let mut raw: Vec<_> = extra.iter().map(|asc| Decoder::new(asc).unwrap()).collect();
	// ADTS cannot signal single-rate SBR at a 48 kHz core rate.
	let mut adts = (!single).then(|| AdtsDecoder::new(AdtsConfig::parse(stream).unwrap()));
	for decoder in raw.iter().chain([&reference]) {
		assert_eq!(
			matches!(decoder.config().layout, Layout::Program(_)),
			matches!(kind, Stream::Surround)
		);
	}
	let formats = raw
		.iter()
		.chain([&reference])
		.map(|d| (d.config(), d.frame_len()))
		.chain(adts.iter().map(|d| (d.config(), d.frame_len())));
	for (config, frame_len) in formats {
		assert_eq!(
			(config.rate, usize::from(config.channels), frame_len),
			(rate, channels, samples)
		);
	}
	let mut result = Accuracy {
		frames: 0,
		rms: 0.0,
		peak: 0.0,
		rounded: 0.0,
	};
	let mut remaining = stream;
	let mut pcm = vec![0.0; channels * samples];
	let mut other = vec![0.0; channels * samples];
	let mut separated = false;
	while !remaining.is_empty() {
		let header = parse_adts(remaining).unwrap();
		let (packet, rest) = remaining.split_at(usize::from(header.frame_bytes));
		remaining = rest;
		let block = &packet[usize::from(header.header_bytes)..];
		assert_eq!(reference.decode_interleaved(block, &mut pcm), Ok(samples));
		if let Some(decoder) = &mut adts {
			assert_eq!(decoder.decode_interleaved(packet, &mut other), Ok(samples));
			assert_eq!(pcm, other);
		}
		for decoder in &mut raw {
			assert_eq!(decoder.decode_interleaved(block, &mut other), Ok(samples));
			assert_eq!(pcm, other);
		}
		separated |= pcm.as_chunks::<2>().0.iter().any(|s| s[0] != s[1]);
		for (i, &sample) in pcm.iter().enumerate() {
			assert!(sample.is_finite());
			let channel = i % channels;
			let start = result.frames * pcm.len() + i - channel;
			let j = start + ff[channel];
			let k = start + iso[channel];
			let exact = f32::from_le_bytes(floats[4 * j..][..4].try_into().unwrap());
			let rounded = i16::from_le_bytes(quantized[2 * k..][..2].try_into().unwrap());
			let delta = (f64::from(sample) - f64::from(exact)).abs();
			result.peak = result.peak.max(delta);
			result.rms += delta * delta;
			result.rounded = result
				.rounded
				.max((f64::from(sample) - f64::from(rounded) / 32768.0).abs());
		}
		result.frames += 1;
	}
	assert!(separated);
	let n = result.frames * pcm.len();
	assert_eq!(floats.len(), 4 * n);
	assert_eq!(quantized.len(), 2 * n);
	result.rms = (result.rms / n as f64).sqrt();
	// The harness's ISO/IEC 14496-26 full-accuracy limits. Quantization
	// of the 16-bit oracle itself contributes RMS error.
	assert!(result.rms < 1.0 / 32768.0 / 12.0_f64.sqrt());
	assert!(result.peak < 1.0 / 16384.0);
	assert!(result.rounded < 1.0 / 16384.0);
	result
}
