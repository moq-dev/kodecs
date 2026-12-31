//! Stable replay and libFuzzer use the same targets.
use crate::{
	AdtsConfig, AdtsDecoder, ChannelLayout, Decoder, Encoder, Error, SampleRate, api, parse_adts, parse_config,
};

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

/// Decode one packet with two decoders of the same history, interleaved and planar. Both have to give the same.
fn both(
	channels: usize,
	n: usize,
	interleaved: impl FnOnce(&mut [f32]) -> Result<usize, Error>,
	planar: impl FnOnce(&mut [&mut [f32]]) -> Result<usize, Error>,
) {
	let mut pcm = vec![0.0; channels * n];
	let mut planes = vec![0.0; channels * n];
	let mut slices: Vec<_> = planes.chunks_exact_mut(n).collect();
	let result = interleaved(&mut pcm);
	assert_eq!(planar(&mut slices), result);
	if result.is_ok() {
		assert_eq!(result, Ok(n));
		assert!(pcm.iter().all(|x| x.is_finite()));
	}
	// An error leaves both as they were.
	for (channel, plane) in planes.chunks_exact(n).enumerate() {
		assert!(plane.iter().eq(pcm[channel..].iter().step_by(channels)));
	}
}

/// Decode a stream of ADTS frames, as far as it has them.
pub fn aac_adts(bytes: &[u8]) {
	let Ok(config) = AdtsConfig::parse(bytes) else { return };
	let (mut a, mut b) = (AdtsDecoder::new(config), AdtsDecoder::new(config));
	assert_eq!(a.config(), config.config());
	let channels = usize::from(a.config().channels);
	let mut stream = bytes;
	while let Ok(header) = parse_adts(stream) {
		assert!(u16::from(header.header_bytes) <= header.frame_bytes);
		let Some((frame, rest)) = stream.split_at_checked(usize::from(header.frame_bytes)) else {
			break;
		};
		let n = a.packet_len(frame).unwrap();
		assert_eq!(n, usize::from(header.blocks) * a.frame_len());
		both(
			channels,
			n,
			|pcm| a.decode_interleaved(frame, pcm),
			|planes| b.decode_planar(frame, planes),
		);
		stream = rest;
	}
	// Whatever that left, a reset starts over.
	a.reset();
	let mut fresh = AdtsDecoder::new(config);
	if let Ok(n) = a.packet_len(bytes) {
		let frame = &bytes[..usize::from(parse_adts(bytes).unwrap().frame_bytes).min(bytes.len())];
		both(
			channels,
			n,
			|pcm| a.decode_interleaved(frame, pcm),
			|planes| fresh.decode_planar(frame, planes),
		);
	}
}

/// Decode raw access units: the size of an AudioSpecificConfig in one byte, the config, and then units that each
/// come after their size in two bytes. The last one may be shorter than that.
pub fn aac_decode(bytes: &[u8]) {
	// Also accept a bare AU, so reaching the decoder needs no valid container.
	let mut decoder = Decoder::new(&[0x12, 0x10]).unwrap();
	let mut pcm = [0.0; 2048];
	if decoder.decode_interleaved(bytes, &mut pcm).is_ok() {
		assert!(pcm.iter().all(|x| x.is_finite()));
	}
	let Some((&size, rest)) = bytes.split_first() else {
		return;
	};
	let Some((asc, mut rest)) = rest.split_at_checked(usize::from(size)) else {
		return;
	};
	let (Ok(mut a), Ok(mut b)) = (Decoder::new(asc), Decoder::new(asc)) else {
		return;
	};
	let (channels, n) = (usize::from(a.config().channels), a.frame_len());
	while let Some((&size, units)) = rest.split_first_chunk() {
		let (unit, next) = units.split_at(usize::from(u16::from_be_bytes(size)).min(units.len()));
		both(
			channels,
			n,
			|pcm| a.decode_interleaved(unit, pcm),
			|planes| b.decode_planar(unit, planes),
		);
		rest = next;
	}
}

/// The input of [`aac_decode`] for a config and its units.
fn stream<'a>(asc: &[u8], units: impl IntoIterator<Item = &'a [u8]>) -> Vec<u8> {
	let mut bytes = vec![u8::try_from(asc.len()).unwrap()];
	bytes.extend(asc);
	for unit in units {
		bytes.extend(u16::try_from(unit.len()).unwrap().to_be_bytes());
		bytes.extend(unit);
	}
	bytes
}

/// The ADTS frames of a file, and where the access unit of each starts.
fn frames(mut bytes: &'static [u8]) -> Vec<(&'static [u8], usize)> {
	let mut frames = vec![];
	while !bytes.is_empty() {
		let h = parse_adts(bytes).unwrap();
		let (frame, rest) = bytes.split_at(usize::from(h.frame_bytes));
		frames.push((frame, usize::from(h.header_bytes)));
		bytes = rest;
	}
	frames
}

const RATES: [u32; 12] = [
	96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000,
];

/// Start over before a frame, in [`aac_encode`].
const RESET: u8 = 1;
/// A few tones that can be far apart in level, of which the loudest starts within the frame.
const SPARSE: u8 = 2;

/// A rate, a layout and a bitrate, then frames of seven bytes: flags, what to do, how loud, and a sample
/// that can be anything. Every unit has to decode, and to stay within both limits on its size. Planar
/// input has to give the same units, and a reset the same as a new encoder.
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
	let mut planar = Encoder::new(sample_rate, layout, bits(bitrate)).unwrap();
	let mut decoder = Decoder::new(&encoder.config()).unwrap();
	let config = decoder.config();
	assert_eq!((usize::from(config.channels), config.rate), (channels, rate));

	let mut unit = vec![0; encoder.max_packet_len()];
	let mut other = unit.clone();
	let mut samples = vec![0.0; channels * Encoder::FRAME_LEN];
	let mut pcm = vec![0.0; channels * decoder.frame_len()];
	let mut noise = 0x9e37_79b9_u32;
	let (mut spent, mut allowed) = (0u64, 0u64);
	for frame in frames.as_chunks::<7>().0.iter().take(32) {
		let [flags, op, level, raw @ ..] = *frame;
		let [quiet, lines @ ..] = raw;
		let raw = f32::from_le_bytes(raw);
		let gain = 2.0f32.powi(i32::from(level % 41) - 24);
		let faint = 2.0f32.powi(i32::from(quiet % 41) - 24);
		let tone = |line: u8, t: usize| (f32::from(line) * t as f32 * std::f32::consts::PI / 512.0).sin();
		let start = usize::from(op >> 4) * 64;
		for (i, it) in samples.iter_mut().enumerate() {
			let (t, channel) = (i / channels, i % channels);
			noise = noise.wrapping_mul(0x915f_77f5).wrapping_add(1);
			let white = (noise as i32) as f32 / 2.0f32.powi(31);
			*it = match op & 7 {
				_ if flags & SPARSE != 0 => {
					let loud = if t < start { 0.0 } else { gain * tone(lines[0], t) };
					loud + faint * (tone(lines[1], t) + tone(lines[2], t))
				}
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
		if flags & RESET != 0 {
			encoder.reset();
			planar = Encoder::new(sample_rate, layout, encoder.bitrate()).unwrap();
			(spent, allowed) = (0, 0);
		}
		if op & 8 != 0 {
			encoder.set_bitrate(bits(level)).unwrap();
			planar.set_bitrate(bits(level)).unwrap();
		}
		let planes: Vec<Vec<_>> = (0..channels)
			.map(|it| samples[it..].iter().step_by(channels).copied().collect())
			.collect();
		let planes: Vec<_> = planes.iter().map(Vec::as_slice).collect();
		let result = encoder.encode_interleaved(&samples, &mut unit);
		assert_eq!(planar.encode_planar(&planes, &mut other), result);
		match result {
			Ok(length) => {
				assert!(length <= encoder.max_packet_len());
				assert_eq!(unit[..length], other[..length]);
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
		let asc = [0x13, if mode == 0 { 0x10 } else { 0x08 }];
		seeds.push(("aac_decode", stream(&asc, [&au[..], &au])));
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
			"config_cases" => {
				// With parametric stereo, programs and explicit replication, among others.
				if bytes.len() < 256 {
					let units = [0, 20].map(he::access_unit);
					seeds.push(("aac_decode", stream(&bytes, units.iter().map(Vec::as_slice))));
				}
				seeds.push(("aac_asc", bytes));
			}
			"adts_cases" => seeds.push(("aac_adts", bytes)),
			"block_cases" => {
				let (asc, unit) = bytes.split_at(2);
				seeds.push(("aac_decode", stream(asc, [unit])));
			}
			_ => {}
		}
	}
	for layout in [1, 2, 3, 4, 5, 6, 8] {
		for (rate, bitrate) in [(0, 40), (3, 90), (4, 255), (8, 0), (11, 120)] {
			let mut seed = vec![rate, layout, bitrate];
			for (flags, op, level, raw) in [
				(0, 1, 20, 0.0f32.to_le_bytes()),
				(0, 2, 23, [0; 4]),
				(0, 0x81, 23, [0; 4]),
				(0, 0x1f, 24, [0; 4]),
				(0, 4, 0, 65536.0f32.to_le_bytes()),
				(0, 3, 0, f32::NAN.to_le_bytes()),
				(0, 0, 0, [0; 4]),
				(0, 5, 0, 1e-40f32.to_le_bytes()),
				(0, 6, 22, [0; 4]),
				(RESET | SPARSE, 0, 0, [7, 13, 90, 245]),
				(SPARSE, 0xf0, 39, [7, 13, 90, 245]),
				(SPARSE, 0, 39, [7, 13, 90, 245]),
				(SPARSE, 0x70, 24, [30, 200, 3, 100]),
			] {
				seed.extend([flags, op, level]);
				seed.extend(raw);
			}
			seeds.push(("aac_encode", seed));
		}
	}
	let (tones, he) = (
		include_bytes!("../tests/data/tones.aac"),
		include_bytes!("../tests/data/he-v2.aac"),
	);
	for (file, asc) in [(&tones[..], &[0x12, 0x10][..]), (he, &[0xeb, 0x09, 0x88])] {
		let frames = frames(file);
		seeds.push(("aac_adts", file.to_vec()));
		seeds.push((
			"aac_decode",
			stream(asc, frames.iter().map(|&(frame, at)| &frame[at..])),
		));
		for (frame, at) in frames {
			let raw = &frame[at..];
			seeds.push(("aac_adts", frame.to_vec()));
			seeds.push(("aac_decode", raw.to_vec()));
			for n in 0..raw.len().min(8) {
				seeds.push(("aac_decode", raw[..n].to_vec()));
			}
		}
	}
	for file in [
		&include_bytes!("../tests/data/crc.aac")[..],
		include_bytes!("../tests/data/crc-grouped.aac"),
		include_bytes!("../tests/data/crc-he-v2.aac"),
	] {
		seeds.push(("aac_adts", file.to_vec()));
	}
	seeds
}
