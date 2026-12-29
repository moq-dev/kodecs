//! Stable replay and libFuzzer use the same targets.
use crate::{AdtsConfig, AdtsDecoder, ChannelLayout, Decoder, Encoder, SampleRate, api, parse_adts, parse_config};

#[path = "../tests/data/he.rs"]
mod he;

/// Exercise arbitrary fill bytes without first passing the LC Huffman
/// decoder. Reuse the first header and time references on a second pass.
pub fn aac_sbr(bytes: &[u8]) {
	let Some((&kind, payload)) = bytes.split_first() else {
		return;
	};
	if payload.is_empty() || payload.len() > 269 {
		return;
	}
	let pair = u32::from(kind & 1);
	let config = api::parse_config(&[0x13, if pair == 1 { 0x10 } else { 0x08 }]).unwrap();
	let span = ((payload.len() as u32) << 16) | (pair << 25);
	let mut frame = api::SbrFrame::new();
	for _ in 0..2 {
		if api::side_info(payload, span, config, &mut frame).is_err() {
			break;
		}
	}
}

/// Check output dimensions for arbitrary AudioSpecificConfigs.
pub fn aac_asc(bytes: &[u8]) {
	if let Ok(cfg) = parse_config(bytes) {
		assert!((1..=8).contains(&cfg.channels));
		assert!(cfg.rate == cfg.core_rate || cfg.rate == 2 * cfg.core_rate);
		assert_eq!(Decoder::new(bytes).unwrap().config(), cfg);
	}
}

/// Parse and decode an arbitrary ADTS frame.
pub fn aac_adts(bytes: &[u8]) {
	if let Ok(header) = parse_adts(bytes) {
		assert!(usize::from(header.header_bytes) <= bytes.len());
		assert!(u16::from(header.header_bytes) <= header.frame_bytes);
		if let Ok(config) = AdtsConfig::parse(bytes) {
			let mut decoder = AdtsDecoder::new(config);
			assert_eq!(decoder.config(), config.config());
			let mut pcm = vec![0.0; usize::from(header.blocks) * 8 * 2048];
			if let Some(frame) = bytes.get(..usize::from(header.frame_bytes))
				&& decoder.decode_interleaved(frame, &mut pcm).is_ok()
			{
				assert!(pcm.iter().all(|x| x.is_finite()));
			}
		}
	}
}

/// Decode arbitrary raw access units.
pub fn aac_decode(bytes: &[u8]) {
	// Also accept a bare AU, so reaching the decoder needs no valid container.
	let mut decoder = Decoder::new(&[0x12, 0x10]).unwrap();
	let mut pcm = [0.0; 2048];
	if decoder.decode_interleaved(bytes, &mut pcm).is_ok() {
		assert!(pcm.iter().all(|x| x.is_finite()));
	}
	if let Some((asc, raw)) = bytes.split_at_checked(2)
		&& let Ok(mut decoder) = Decoder::new(asc)
	{
		let mut pcm = [0.0; 8 * 2048];
		if decoder.decode_interleaved(raw, &mut pcm).is_ok() {
			assert!(pcm.iter().all(|x| x.is_finite()));
		}
	}
}

const RATES: [u32; 12] = [
	96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000,
];

/// A rate, a layout and a bitrate, then frames of six bytes: what to do, how loud, and a sample
/// that can be anything. Every unit has to decode, and to stay within both limits on its size.
pub fn aac_encode(bytes: &[u8]) {
	let Some((&[rate, layout, bitrate], frames)) = bytes.split_first_chunk::<3>() else {
		return;
	};
	let rate = RATES[usize::from(rate) % RATES.len()];
	let Ok(layout) = ChannelLayout::try_from(usize::from(layout % 10)) else {
		return;
	};
	let channels = layout.channels();
	let sample_rate = SampleRate::try_from(rate).unwrap();
	let (least, most) = Encoder::bitrates(sample_rate, layout).into_inner();
	let bits = |it: u8| least + ((u64::from(most - least) * u64::from(it).pow(2)) / 255u64.pow(2)) as u32;
	let mut encoder = Encoder::new(sample_rate, layout, bits(bitrate)).unwrap();
	let mut decoder = Decoder::new(&encoder.config()).unwrap();
	let config = decoder.config();
	assert_eq!((usize::from(config.channels), config.rate), (channels, rate));

	let mut unit = vec![0; encoder.max_packet_len()];
	let mut samples = vec![0.0; channels * Encoder::FRAME_LEN];
	let mut pcm = vec![0.0; channels * decoder.frame_len()];
	let mut noise = 0x9e37_79b9_u32;
	let (mut spent, mut allowed) = (0u64, 0u64);
	for frame in frames.as_chunks::<6>().0.iter().take(32) {
		let [op, level, raw @ ..] = *frame;
		let raw = f32::from_le_bytes(raw);
		let gain = 2.0f32.powi(i32::from(level % 40) - 24);
		let start = usize::from(op >> 4) * 64;
		for (i, it) in samples.iter_mut().enumerate() {
			let (t, channel) = (i / channels, i % channels);
			noise = noise.wrapping_mul(0x915f_77f5).wrapping_add(1);
			let white = (noise as i32) as f32 / 2.0f32.powi(31);
			*it = match op & 7 {
				_ if t < start => 0.0,
				0 => 0.0,
				1 => gain * white,
				2 => gain * (t as f32 * (channel + 1) as f32 * f32::from(level) / 256.0).sin(),
				3 if t == start => raw,
				4 if t % 2 == 0 => raw,
				5 => raw,
				6 if channel == 0 => gain * white,
				7 if t % 128 == usize::from(level) % 128 => gain,
				_ => 0.0,
			};
		}
		if op & 8 != 0 {
			encoder.set_bitrate(bits(level)).unwrap();
		}
		match encoder.encode_interleaved(&samples, &mut unit) {
			Ok(length) => {
				assert!(length <= encoder.max_packet_len());
				(spent, allowed) = (
					spent + 8 * length as u64 * u64::from(rate),
					allowed + 1024 * u64::from(encoder.bitrate()),
				);
				assert!(spent <= allowed);
				decoder.decode_interleaved(&unit[..length], &mut pcm).unwrap();
				assert!(pcm.iter().all(|x| x.is_finite()));
			}
			Err(_) => assert!(samples.iter().any(|x| !x.is_finite() || x.abs() > 65536.0)),
		}
	}
}

/// Both the nightly corpus and stable replay include the interpreter cases
/// and real audio with and without transport headers.
pub fn seeds() -> Vec<(&'static str, Vec<u8>)> {
	let mut seeds = vec![];
	for mode in [0, 20, 34] {
		let au = he::access_unit(mode);
		let mut raw = vec![0x13, if mode == 0 { 0x10 } else { 0x08 }];
		raw.extend_from_slice(&au);
		seeds.push(("aac_decode", raw));
		let mut fill = vec![u8::from(mode == 0)];
		fill.extend(he::payload(mode));
		seeds.push(("aac_sbr", fill));
	}
	for line in include_str!("../mir/cases.txt").lines() {
		let mut fields = line.split(' ');
		let name = fields.next().unwrap();
		let hex = fields.next().unwrap();
		let bytes: Vec<_> = (0..hex.len())
			.step_by(2)
			.map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
			.collect();
		match name {
			"config_cases" => seeds.push(("aac_asc", bytes)),
			"adts_cases" => seeds.push(("aac_adts", bytes)),
			"block_cases" => seeds.push(("aac_decode", bytes)),
			_ => {}
		}
	}
	for layout in [1, 2, 3, 4, 5, 6, 8] {
		for (rate, bitrate) in [(0, 40), (3, 90), (4, 255), (8, 0), (11, 120)] {
			let mut seed = vec![rate, layout, bitrate];
			for (op, level, raw) in [
				(1, 20, 0.0f32),
				(2, 23, 0.0),
				(0x81, 23, 0.0),
				(0x1f, 24, 0.0),
				(4, 0, 65536.0),
				(3, 0, f32::NAN),
				(0, 0, 0.0),
				(5, 0, 1e-40),
				(6, 22, 0.0),
			] {
				seed.extend([op, level]);
				seed.extend(raw.to_le_bytes());
			}
			seeds.push(("aac_encode", seed));
		}
	}
	let mut bytes = &include_bytes!("../tests/data/tones.aac")[..];
	while !bytes.is_empty() {
		let h = parse_adts(bytes).unwrap();
		let (frame, rest) = bytes.split_at(usize::from(h.frame_bytes));
		seeds.push(("aac_adts", frame.to_vec()));
		let raw = &frame[usize::from(h.header_bytes)..];
		seeds.push(("aac_decode", raw.to_vec()));
		for n in 0..raw.len().min(8) {
			seeds.push(("aac_decode", raw[..n].to_vec()));
		}
		bytes = rest;
	}
	seeds
}
