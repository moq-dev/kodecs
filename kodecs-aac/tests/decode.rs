#![forbid(unsafe_code)]
use kodecs_aac::{
	AdtsChannelConfig, AdtsConfig, AdtsDecoder, Channel, ChannelLayout, Decoder, Encoder, Error, Layout, Position,
	SampleRate, Signal, SpeakerLayout, parse_adts, parse_config,
};

// Two independent tones at 723 and 1904 Hz, 44.1 kHz stereo, encoded
// by FFmpeg 9.0 with PNS off. Recipe in the harness README.
const TONES: &[u8] = include_bytes!("data/tones.aac");
const MONO: &[u8] = &[0x12, 0x08];
const STEREO: &[u8] = &[0x12, 0x10];

fn frames() -> Vec<&'static [u8]> {
	let mut stream = TONES;
	let mut packets = Vec::new();
	while !stream.is_empty() {
		let header = parse_adts(stream).unwrap();
		let (packet, rest) = stream.split_at(usize::from(header.frame_bytes));
		packets.push(packet);
		stream = rest;
	}
	packets
}

#[test]
fn framing_and_planes_match_across_window_changes() {
	let mut raw = Decoder::new(STEREO).unwrap();
	let config = AdtsConfig::parse(frames()[0]).unwrap();
	assert_eq!(config.config(), raw.config());
	let mut adts = AdtsDecoder::new(config);
	assert_eq!(adts.config(), config.config());
	let mut pcm = [0.0; 2049];
	pcm[2048] = f32::NAN;
	let (mut l, mut r) = ([0.0; 1024], [0.0; 1024]);
	let mut signal = false;
	for packet in frames() {
		assert_eq!(adts.decode_interleaved(packet, &mut pcm), Ok(1024));
		assert_eq!(raw.decode_planar(&packet[7..], &mut [&mut l, &mut r]), Ok(1024));
		for i in 0..1024 {
			assert_eq!([pcm[2 * i], pcm[2 * i + 1]], [l[i], r[i]]);
			signal |= l[i] != r[i];
		}
		assert!(pcm[2048].is_nan());
	}
	assert!(signal);
}

#[test]
fn numbered_layouts_and_adts_indices() {
	use SpeakerLayout::*;
	for (number, layout, channels) in [
		(1, Mono, 1),
		(2, Stereo, 2),
		(3, Surround30, 3),
		(4, Surround40, 4),
		(5, Surround50, 5),
		(6, Surround51, 6),
		(7, Surround71Front, 8),
		(11, Surround61, 7),
		(12, Surround71, 8),
	] {
		let asc = [0x12, number << 3];
		let config = parse_config(&asc).unwrap();
		assert_eq!(config.layout, Layout::Standard(layout));
		assert_eq!(layout.channels(), usize::from(channels));
		assert_eq!(config.channels, channels);
		assert_eq!(Decoder::new(&asc).unwrap().config(), config);
		if number <= 7 {
			let mut bytes = TONES[..7].to_vec();
			bytes[2] = (bytes[2] & !1) | (number >> 2);
			bytes[3] = (bytes[3] & 0x3f) | (number << 6);
			let header = parse_adts(&bytes).unwrap();
			assert_eq!(header.channel_config, AdtsChannelConfig::Standard(layout));
			assert_eq!(header.config(), Ok(config));
		}
	}
	let ps = parse_config(&[0xeb, 0x8a, 0x08]).unwrap();
	assert_eq!(ps.channels, 2);
	assert_eq!(ps.layout, Layout::Standard(Mono));
}

#[test]
fn wrong_framing_is_rejected_before_writing() {
	let first = frames()[0];
	let mut raw = Decoder::new(STEREO).unwrap();
	let mut adts = AdtsDecoder::new(AdtsConfig::parse(first).unwrap());
	let mut pcm = [1.0; 2048];
	assert!(raw.decode_interleaved(first, &mut pcm).is_err());
	assert!(adts.decode_interleaved(&first[7..], &mut pcm).is_err());
	assert_eq!(pcm, [1.0; 2048]);
}

/// Blocks of one ADTS frame each as one frame. For checksums, each has to begin with a single channel, of `crc` bits
/// after its identifier, and to have no other element that they cover.
fn grouped(frames: &[&[u8]], crc: Option<usize>) -> Vec<u8> {
	let mut bytes = frames[0][..7].to_vec();
	let positions = 7..7 + 2 * (frames.len() - 1);
	if crc.is_some() {
		bytes[1] &= !1;
		let mut offset = 0u16;
		for frame in &frames[..frames.len() - 1] {
			offset += (frame.len() - 7 + 2) as u16;
			bytes.extend(offset.to_be_bytes());
		}
		bytes.extend([0, 0]);
	}
	for frame in frames {
		bytes.extend(&frame[7..]);
		if let Some(length) = crc
			&& frames.len() > 1
		{
			bytes.extend(checksum(&single(&frame[7..], length)));
		}
	}
	let n = bytes.len();
	bytes[3] = (bytes[3] & !3) | (n >> 11) as u8;
	bytes[4] = (n >> 3) as u8;
	bytes[5] = (bytes[5] & 0x1f) | (n << 5) as u8;
	bytes[6] = (bytes[6] & !3) | (frames.len() - 1) as u8;
	if let Some(length) = crc {
		let mut covered = bits(&bytes[..positions.end]);
		if frames.len() == 1 {
			covered.extend(single(&frames[0][7..], length));
		}
		bytes[positions.end..][..2].copy_from_slice(&checksum(&covered));
	}
	bytes
}

fn bits(bytes: &[u8]) -> Vec<bool> {
	bytes
		.iter()
		.flat_map(|byte| (0..8).rev().map(move |i| byte >> i & 1 == 1))
		.collect()
}

/// The first 192 bits after the identifier of a block's first element, a single channel, with zeros for those that it lacks.
fn single(block: &[u8], length: usize) -> Vec<bool> {
	let mut covered = bits(block);
	assert_eq!(covered[..3], [false; 3]);
	covered.drain(..3);
	covered.truncate(length);
	covered.resize(192, false);
	covered
}

/// The remainder of ISO/IEC 11172-3, 2.4.3.1, one bit at a time.
fn checksum(covered: &[bool]) -> [u8; 2] {
	let mut crc = 0xffffu16;
	for &bit in covered {
		let carry = (crc >> 15 == 1) != bit;
		crc <<= 1;
		if carry {
			crc ^= 0x8005;
		}
	}
	crc.to_be_bytes()
}

/// ADTS frames of one block each, of noise in one channel.
fn mono_frames() -> Vec<Vec<u8>> {
	let mut encoder = Encoder::new(SampleRate::Hz44100, ChannelLayout::Mono, 64_000).unwrap();
	let mut unit = vec![0; encoder.max_packet_len()];
	let mut noise = 1u32;
	(0..4)
		.map(|_| {
			let samples: Vec<_> = (0..1024)
				.map(|_| {
					noise = noise.wrapping_mul(0x915f_77f5).wrapping_add(1);
					(noise as i32) as f32 / 2.0f32.powi(33)
				})
				.collect();
			let n = encoder.encode_interleaved(&samples, &mut unit).unwrap();
			let mut frame = vec![0xff, 0xf1, 0x50, 0x40, 0, 0x1f, 0xfc];
			frame.extend(&unit[..n]);
			grouped(&[&frame], None)
		})
		.collect()
}

#[test]
fn adts_one_through_four_blocks() {
	let mono = mono_frames();
	let mono: Vec<_> = mono.iter().map(Vec::as_slice).collect();
	for (frames, channels, checked) in [(frames(), 2, None), (mono, 1, Some(192))] {
		let mut single = AdtsDecoder::new(AdtsConfig::parse(frames[0]).unwrap());
		let size = 1024 * channels;
		let mut expected = vec![0.0; 4 * size];
		for n in 1..=4 {
			single
				.decode_interleaved(frames[n - 1], &mut expected[(n - 1) * size..])
				.unwrap();
			for crc in [checked, None] {
				let packet = grouped(&frames[..n], crc);
				let mut decoder = AdtsDecoder::new(AdtsConfig::parse(&packet).unwrap());
				let mut out = vec![0.0; 4 * size];
				assert_eq!(decoder.packet_len(&packet), Ok(n * 1024));
				assert_eq!(decoder.decode_interleaved(&packet, &mut out), Ok(n * 1024));
				assert_eq!(out, expected);
			}
		}
	}
}

/// The ADTS frames of a stream.
fn split(mut stream: &[u8]) -> Vec<&[u8]> {
	let mut frames = Vec::new();
	while !stream.is_empty() {
		let (frame, rest) = stream.split_at(usize::from(parse_adts(stream).unwrap().frame_bytes));
		frames.push(frame);
		stream = rest;
	}
	frames
}

// CRC-protected ADTS by FDK AAC 2.0.3: channel pairs with one and four blocks a frame, and HE-AAC v2 with
// two. Recipe in the harness README.
const CHECKED: [(&[u8], u8); 3] = [
	(include_bytes!("data/crc.aac"), 1),
	(include_bytes!("data/crc-grouped.aac"), 4),
	(include_bytes!("data/crc-he-v2.aac"), 2),
];

#[test]
fn checksums_of_another_encoder_match() {
	for (stream, blocks) in CHECKED {
		let mut decoder = AdtsDecoder::new(AdtsConfig::parse(stream).unwrap());
		let mut heard = false;
		for frame in split(stream) {
			let header = parse_adts(frame).unwrap();
			assert_eq!((header.blocks, header.header_bytes), (blocks, 7 + 2 * blocks));
			let n = decoder.packet_len(frame).unwrap();
			let mut out = vec![0.0; 2 * n];
			assert_eq!(decoder.decode_interleaved(frame, &mut out), Ok(n));
			heard |= out.iter().any(|x| x.abs() > 0.01);
		}
		assert!(heard);
	}
}

/// Any change of what a checksum covers, or of the checksum, fails and leaves no trace.
#[test]
fn checksums_reject_damage() {
	for (stream, _) in CHECKED {
		let frames = split(stream);
		let config = AdtsConfig::parse(stream).unwrap();
		let (mut a, mut b) = (AdtsDecoder::new(config), AdtsDecoder::new(config));
		let n = a.packet_len(frames[0]).unwrap();
		let (mut out, mut expected) = (vec![0.0; 2 * n], vec![0.0; 2 * n]);
		a.decode_interleaved(frames[0], &mut out).unwrap();
		b.decode_interleaved(frames[0], &mut expected).unwrap();
		let start = usize::from(parse_adts(frames[1]).unwrap().header_bytes);
		// The header with its checksum, and the first 192 bits of the first element.
		for at in (0..8 * start + 3 + 192).filter(|at| !(8 * start..8 * start + 3).contains(at)) {
			let mut bad = frames[1].to_vec();
			bad[at / 8] ^= 0x80 >> (at % 8);
			assert!(a.decode_interleaved(&bad, &mut out).is_err(), "bit {at}");
			assert_eq!(out, expected);
		}
		a.decode_interleaved(frames[1], &mut out).unwrap();
		b.decode_interleaved(frames[1], &mut expected).unwrap();
		assert_eq!(out, expected);
	}
}

/// All of the header is covered, even the bits that change nothing, and a bad checksum alone is a fault.
#[test]
fn a_bad_checksum_is_invalid() {
	let mono = mono_frames();
	for n in 1..=4 {
		let blocks: Vec<_> = mono[..n].iter().map(Vec::as_slice).collect();
		let good = grouped(&blocks, Some(192));
		let mut decoder = AdtsDecoder::new(AdtsConfig::parse(&good).unwrap());
		let mut out = vec![1.0; n * 1024];
		let header = 7 + 2 * n;
		// A private bit, the checksum of the header, and that of the last block.
		let last = if n > 1 { good.len() - 1 } else { header - 1 };
		for (at, bit) in [(2, 2), (header - 1, 1), (header - 2, 0x80), (last, 1)] {
			let mut bad = good.clone();
			bad[at] ^= bit;
			assert_eq!(decoder.decode_interleaved(&bad, &mut out), Err(Error::Invalid));
		}
		assert!(out.iter().all(|&x| x == 1.0));
		assert_eq!(decoder.decode_interleaved(&good, &mut out), Ok(n * 1024));
	}
}

/// A program and other data are covered whole, a fill element and the end not at all.
#[test]
fn checksums_cover_programs_and_data() {
	type Covered = dyn Fn(&[bool]) -> Vec<bool>;
	let decode = |program: &Covered, data: &Covered| {
		// A program of one channel in front at 44.1 kHz, zeros up to a byte, and no comment.
		let mut fields = vec![(5, 3), (0, 4), (1, 2), (4, 4), (1, 4), (0, 20), (0, 5), (0, 6), (0, 8)];
		// It ends at a byte, so the data needs no bits to align.
		fields.extend([(4, 3), (0, 4), (1, 1), (3, 8)]);
		fields.extend([(0xa5, 8), (0x5a, 8), (0xff, 8), (6, 3), (1, 4), (0x0f, 8)]);
		fields.extend([(0, 3), (0, 4), (0, 22), (7, 3)]);
		let block = packed(&fields);
		let (middle, end) = (56, 56 + 16 + 24);
		let mut bytes = vec![0xff, 0xf0, 0x50, 0x40, 0, 0x1f, 0xfc, 0, 0];
		bytes.extend(&block);
		bytes[4] = (bytes.len() >> 3) as u8;
		bytes[5] |= (bytes.len() << 5) as u8;
		let mut sum = bits(&bytes[..7]);
		let block = bits(&block);
		sum.extend(program(&block[3..middle]));
		sum.extend(data(&block[middle + 3..end]));
		let mut channel = block[end + 15 + 3..][..26].to_vec();
		channel.resize(192, false);
		sum.extend(channel);
		bytes[7..9].copy_from_slice(&checksum(&sum));
		let mut decoder = AdtsDecoder::new(AdtsConfig::parse(&bytes).unwrap());
		decoder.decode_interleaved(&bytes, &mut [0.0; 1024])
	};
	let whole = <[bool]>::to_vec;
	assert_eq!(decode(&whole, &whole), Ok(1024));
	for wrong in [&|bits: &[bool]| bits[..bits.len() - 1].to_vec(), &|_: &[bool]| vec![]] as [&Covered; 2] {
		assert_eq!(decode(wrong, &whole), Err(Error::Invalid));
		assert_eq!(decode(&whole, wrong), Err(Error::Invalid));
	}
}

/// Whatever came before, a reset gives the samples of a new decoder.
#[test]
fn a_reset_starts_over() {
	fn check<D>(open: impl Fn() -> D, reset: impl Fn(&mut D), decode: impl Fn(&mut D, usize, &mut [f32])) {
		let mut used = open();
		let mut heard = false;
		// Odd and even counts, as HE-AAC takes turns between two copies of its history.
		for before in [1, 2, 3] {
			for i in 0..before {
				decode(&mut used, i, &mut [0.0; 16384]);
			}
			reset(&mut used);
			let mut fresh = open();
			for i in 1..4 {
				let (mut out, mut expected) = ([0.0; 16384], [0.0; 16384]);
				decode(&mut used, i, &mut out);
				decode(&mut fresh, i, &mut expected);
				heard |= expected.iter().any(|&x| x != 0.0);
				assert_eq!(out, expected);
			}
		}
		assert!(heard);
	}
	let raw = |asc: &'static [u8], units: Vec<Vec<u8>>| {
		check(
			|| Decoder::new(asc).unwrap(),
			Decoder::reset,
			|decoder, i, out| assert!(decoder.decode_interleaved(&units[i], out).is_ok()),
		);
	};
	raw(STEREO, frames().iter().map(|it| it[7..].to_vec()).collect());
	raw(&[0x13, 0x10], vec![he::access_unit(0); 4]);
	raw(&[0xeb, 0x09, 0x88], he_v2().iter().map(|it| it.to_vec()).collect());
	for (stream, _) in CHECKED {
		let frames = split(stream);
		check(
			|| AdtsDecoder::new(AdtsConfig::parse(stream).unwrap()),
			AdtsDecoder::reset,
			|decoder, i, out| assert!(decoder.decode_interleaved(frames[i % frames.len()], out).is_ok()),
		);
	}
}

#[test]
fn errors_leave_history_and_output_untouched() {
	let config = AdtsConfig::parse(TONES).unwrap();
	let mut a = AdtsDecoder::new(config);
	let mut b = AdtsDecoder::new(config);
	let frames = frames();
	let (mut out, mut expected) = ([0.0; 4096], [0.0; 4096]);
	a.decode_interleaved(frames[0], &mut out).unwrap();
	b.decode_interleaved(frames[0], &mut expected).unwrap();
	let mut changed = frames[1].to_vec();
	changed[2] ^= 4;
	assert_eq!(a.decode_interleaved(&changed, &mut out), Err(Error::Changed));
	assert!(a.decode_interleaved(frames[1], &mut out[..2047]).is_err());
	let mut broken = grouped(&frames[1..3], None);
	// Replace the second CPE with a coupling-channel element.
	broken[frames[1].len()] = 2 << 5;
	assert_eq!(a.decode_interleaved(&broken, &mut out), Err(Error::Unsupported));
	assert_eq!(out, expected);
	for frame in &frames[1..] {
		a.decode_interleaved(frame, &mut out).unwrap();
		b.decode_interleaved(frame, &mut expected).unwrap();
		assert_eq!(out, expected);
	}
}

#[test]
fn signalling_is_fixed_before_audio() {
	for s in ["mp4a.40.02", "mp4a.40.2", "mp4a.67"] {
		assert!(Decoder::supports(s));
	}
	for s in ["mp4a.40.5", "MP4A.40.05", "mp4a.40.29"] {
		assert!(Decoder::supports(s));
	}
	assert!(!Decoder::supports("mp4a.40.42"));
	for invalid in [&[0x12, 0x14], &[0x0a, 0x10], &[0x12, 0x68]] {
		assert_eq!(parse_config(invalid), Err(Error::Unsupported));
	}
	// GPAC's last PS flag is missing. The sync word still signals PS.
	for asc in [&[0x13, 0x88, 0x56, 0xe5, 0xa5, 0x48][..], &[0xeb, 0x8a, 0x08]] {
		let mut decoder = Decoder::new(asc).unwrap();
		let c = decoder.config();
		assert_eq!((c.rate, c.channels, c.ps), (44100, 2, Signal::Present));
		assert_eq!(decoder.decode_interleaved(&[], &mut [0.0; 4096]), Err(Error::Truncated));
	}
	let mut implicit = Decoder::new(&[0x13, 0x88]).unwrap();
	assert_eq!(implicit.frame_len(), 2048);
	assert_eq!(implicit.config().channels, 2);
	let mut out = [1.0; 4096];
	implicit.decode_interleaved(&[0, 0, 0, 7], &mut out).unwrap();
	assert_eq!(out, [0.0; 4096]);
	let mut mono = Decoder::new(MONO).unwrap();
	assert_eq!(mono.decode_interleaved(&[0x40], &mut out), Err(Error::Unsupported));
	assert_eq!(mono.decode_interleaved(&[0, 0, 0, 7, 0], &mut out), Err(Error::Invalid));
}

/// Pack the fields of small synthetic elements MSB first.
fn packed(fields: &[(usize, usize)]) -> Vec<u8> {
	let mut out = vec![];
	let mut len = 0;
	for &(value, width) in fields {
		assert!(value < 1 << width);
		for i in (0..width).rev() {
			if len % 8 == 0 {
				out.push(0);
			}
			out[len / 8] |= (((value >> i) & 1) << (7 - len % 8)) as u8;
			len += 1;
		}
	}
	out
}

#[test]
fn program_pairs_are_distinct_from_singles_and_lfe() {
	// Front CPE tag 15, side CPE tag 0, back SCE tag 7 and LFE tag 0.
	let mut asc = vec![0x12, 0x00];
	asc.extend(packed(&[
		(0, 4),
		(1, 2),
		(4, 4),
		(1, 4),
		(1, 4),
		(1, 4),
		(1, 2),
		(0, 10),
		(31, 5),
		(16, 5),
		(7, 5),
		(0, 4),
	]));
	asc.push(0);
	let config = parse_config(&asc).unwrap();
	use Channel::{Pair, Single};
	use Position::{Back, Front, Lfe, Side};
	let Layout::Program(program) = config.layout else {
		panic!("expected a program")
	};
	assert_eq!(
		program.channels(),
		&[
			Pair(Front),
			Pair(Front),
			Pair(Side),
			Pair(Side),
			Single(Back),
			Single(Lfe)
		]
	);
}

#[test]
fn program_tags_route_independent_of_element_order() {
	// Two front SCEs in declaration order 3, 7.
	let mut pce = vec![
		(0, 4),
		(1, 2),
		(4, 4),
		(2, 4),
		(0, 4),
		(0, 4),
		(0, 2),
		(0, 3),
		(0, 4),
		(0, 3),
		(3, 5),
		(7, 5),
	];
	let mut asc = vec![0x12, 0x00];
	asc.extend(packed(&pce));
	asc.push(0);
	let mut decoder = Decoder::new(&asc).unwrap();
	let Layout::Program(program) = decoder.config().layout else {
		panic!("expected a program")
	};
	assert_eq!(program.channels(), &[Channel::Single(Position::Front); 2]);
	let mut pcm = [0.0; 2048];
	// Tag 7 has noise in the lowest band. Tag 3 is silent.
	let frame = packed(&[
		(7, 7),
		(110, 8),
		(2, 11),
		(13, 4),
		(1, 5),
		(256, 9),
		(0, 3),
		(3, 7),
		(0, 22),
		(7, 3),
	]);
	decoder.decode_interleaved(&frame, &mut pcm).unwrap();
	assert!(pcm.as_chunks::<2>().0.iter().all(|s| s[0] == 0.0));
	assert!(pcm.as_chunks::<2>().0.iter().any(|s| s[1] != 0.0));
	pce.insert(0, (5, 3));
	let mut adts = vec![0xff, 0xf1, 0x50, 0, 0, 0x1f, 0xfc];
	adts.extend(packed(&pce));
	adts.push(0);
	adts.extend_from_slice(&frame);
	let adts = grouped(&[&adts], None);
	let header = parse_adts(&adts).unwrap();
	assert_eq!(header.channel_config, AdtsChannelConfig::Program);
	assert_eq!(header.config(), Err(Error::Unsupported));
	assert_eq!(AdtsConfig::parse(&adts[..7]), Err(Error::Truncated));
	let config = AdtsConfig::parse(&adts).unwrap();
	assert_eq!(config.config(), decoder.config());
	let mut from_adts = [0.0; 2048];
	AdtsDecoder::new(config)
		.decode_interleaved(&adts, &mut from_adts)
		.unwrap();
	assert_eq!(pcm, from_adts);

	*pce.last_mut().unwrap() = (6, 5);
	let mut changed = packed(&pce);
	changed.push(0);
	changed.extend_from_slice(&frame);
	assert_eq!(decoder.decode_interleaved(&changed, &mut pcm), Err(Error::Changed));
}

#[test]
fn dse_fill_and_pulse() {
	let mut decoder = Decoder::new(MONO).unwrap();
	// Unaligned DSE, one fill byte, SCE with one pulse in an otherwise
	// zero codebook-1 quad. The pulse changes the quantized zero to -4.
	let frame = packed(&[
		(4, 3),
		(0, 5),
		(1, 8),
		(0xff, 8),
		(6, 3),
		(1, 4),
		(0, 8),
		(0, 7),
		(150, 8),
		(2, 11),
		(1, 4),
		(1, 5),
		(0, 1),
		(1, 1),
		(0, 2),
		(0, 6),
		(0, 5),
		(4, 4),
		(0, 2),
		(0, 1),
		(7, 3),
	]);
	let mut pcm = [0.0; 1024];
	decoder.decode_interleaved(&frame, &mut pcm).unwrap();
	assert!(pcm.iter().any(|&x| x != 0.0));
}

#[test]
fn joint_stereo_reconstructs_the_right_channel() {
	// A common long window, one band. The left channel carries one pulse.
	// Two identical mid and side spectra cancel in the right channel.
	for (book, mask, sign) in [
		(1, 2, 0.0),
		(14, 0, -1.0),
		(15, 0, 1.0),
		(15, 1, -1.0),
		(15, 2, -1.0),
		(14, 2, 1.0),
	] {
		let mut fields = vec![(1, 3), (0, 4), (1, 1), (2, 11), (mask, 2)];
		if mask == 1 {
			fields.push((1, 1));
		}
		for codebook in [1, book] {
			fields.extend([(150, 8), (codebook, 4), (1, 5), (0, 1)]);
			if codebook == 1 {
				// Pulse at coefficient 0, no TNS or gain control, zero quad.
				fields.extend([(1, 1), (0, 13), (4, 4), (0, 3)]);
			} else {
				fields.push((0, 3));
			}
		}
		fields.push((7, 3));
		let mut decoder = Decoder::new(STEREO).unwrap();
		let (mut l, mut r) = ([0.0; 1024], [0.0; 1024]);
		decoder.decode_planar(&packed(&fields), &mut [&mut l, &mut r]).unwrap();
		assert!(l.iter().any(|&x| x != 0.0));
		assert_eq!(r, l.map(|x| x * sign));
	}
}

#[test]
fn tns_filters_the_pulse_in_the_signalled_direction() {
	// A pulse at line 0 feeds a first-order filter across the first band.
	// Reversing its direction leaves all four coefficients unchanged.
	let decode = |length, reverse| {
		let tns = usize::from(length != 0);
		let mut fields = vec![
			(0, 7),
			(160, 8),
			(2, 11),
			(1, 4),
			(1, 5),
			(0, 1),
			(1, 1),
			(0, 13),
			(1, 4),
			(tns, 1),
		];
		if tns != 0 {
			fields.extend([(1, 2), (0, 1), (length, 6), (1, 5), (reverse, 1), (0, 1), (1, 3)]);
		}
		fields.extend([(0, 2), (7, 3)]);
		let mut pcm = [0.0; 1024];
		Decoder::new(MONO)
			.unwrap()
			.decode_interleaved(&packed(&fields), &mut pcm)
			.unwrap();
		pcm
	};
	let plain = decode(0, 0);
	// At 44.1 kHz, the first 48 bands counted down from num_swb
	// are all above the one coded band. Only length 49 reaches it.
	assert_eq!(decode(48, 0), plain);
	assert_eq!(decode(49, 1), plain);
	assert_ne!(decode(49, 0), plain);
}

#[test]
fn numbered_layout_accepts_redundant_program_metadata() {
	// PCE with one front CPE and matrix_mixdown_idx_present.
	let program = |rate, element| {
		let mut bytes = packed(&[
			(5, 3),
			(0, 4),
			(1, 2),
			(rate, 4),
			(1, 4),
			(0, 17),
			(0, 2),
			(1, 1),
			(0, 3),
			(element, 5),
		]);
		bytes.push(0); // comment length
		bytes.extend(&frames()[0][7..]);
		bytes
	};
	let mut decoder = Decoder::new(STEREO).unwrap();
	let (mut out, mut expected) = ([0.0; 2048], [0.0; 2048]);
	Decoder::new(STEREO)
		.unwrap()
		.decode_interleaved(&frames()[0][7..], &mut expected)
		.unwrap();
	assert_eq!(
		decoder.decode_interleaved(&program(3, 16), &mut out),
		Err(Error::Changed)
	);
	assert_eq!(
		decoder.decode_interleaved(&program(4, 0), &mut out),
		Err(Error::Changed)
	);
	decoder.decode_interleaved(&program(4, 16), &mut out).unwrap();
	assert_eq!(out, expected);
}

#[test]
fn surround_speakers_land_in_wave_order() {
	// Activate one core channel at a time. Each row names the elements in
	// bitstream order and their destinations in WAVE order. In configuration
	// 7 the first CPE is the left/right center pair (FFmpeg -strict strict).
	let single = 0;
	let pair = 1;
	let lfe = 3;
	for (number, elements, destinations) in [
		(6, &[single, pair, pair, lfe][..], &[2, 0, 1, 4, 5, 3][..]),
		(7, &[single, pair, pair, pair, lfe], &[2, 6, 7, 0, 1, 4, 5, 3]),
		(11, &[single, pair, pair, single, lfe], &[2, 0, 1, 4, 5, 6, 3]),
		(12, &[single, pair, pair, pair, lfe], &[2, 0, 1, 6, 7, 4, 5, 3]),
	] {
		let channels = destinations.len();
		for (active, &speaker) in destinations.iter().enumerate() {
			let mut fields = Vec::new();
			let mut tags = [0; 4];
			let mut core = 0;
			for &kind in elements {
				fields.extend([(kind, 3), (tags[kind], 4)]);
				tags[kind] += 1;
				if kind == pair {
					fields.push((0, 1)); // independent windows
				}
				for _ in 0..=usize::from(kind == pair) {
					if core == active {
						// One pulse in an otherwise zero codebook-1 quad.
						fields.extend([
							(150, 8),
							(2, 11),
							(1, 4),
							(1, 5),
							(0, 1),
							(1, 1),
							(0, 13),
							(4, 4),
							(0, 3),
						]);
					} else {
						fields.push((0, 22));
					}
					core += 1;
				}
			}
			fields.push((7, 3));
			let unit = packed(&fields);
			let asc = [0x12, number << 3];
			let mut pcm = vec![0.0; channels * 1024];
			let mut planes = vec![vec![0.0; 1025]; channels];
			let mut slices: Vec<_> = planes.iter_mut().map(Vec::as_mut_slice).collect();
			Decoder::new(&asc).unwrap().decode_interleaved(&unit, &mut pcm).unwrap();
			Decoder::new(&asc).unwrap().decode_planar(&unit, &mut slices).unwrap();
			for (ch, plane) in planes.iter().enumerate() {
				assert_eq!(plane[1024], 0.0);
				assert!(plane[..1024].iter().eq(pcm[ch..].iter().step_by(channels)));
				assert_eq!(
					plane.iter().any(|&x| x != 0.0),
					ch == speaker,
					"configuration {number}, core {active}, output {ch}"
				);
			}
		}
	}
}

/// Scalefactor codewords for a step of 60 either way.
const DOWN: (usize, usize) = (0x3ffe8, 18);
const UP: (usize, usize) = (0x7fff3, 19);

/// Noise in every band of a long window. The first is at
/// `global + first - 346`, and each step moves the next band.
fn noise(global: usize, first: usize, steps: &[(usize, usize)]) -> Vec<(usize, usize)> {
	let mut fields = vec![(global, 8), (13, 4), (steps.len() + 1, 5), (first, 9)];
	fields.extend(steps);
	fields.push((0, 3));
	fields
}

fn mono_noise(global: usize, first: usize, steps: &[(usize, usize)]) -> Vec<u8> {
	let mut fields = vec![(0, 7)];
	fields.extend(noise(global, first, steps));
	fields.insert(2, (2 * (steps.len() + 1), 11));
	fields.push((7, 3));
	packed(&fields)
}

#[test]
fn noise_energy_has_no_limit_of_its_own() {
	let decode = |packet: &[u8]| {
		let mut pcm = [0.0; 1024];
		let result = Decoder::new(MONO).unwrap().decode_interleaved(packet, &mut pcm);
		assert!(pcm.iter().all(|x| x.is_finite()));
		result.map(|_| pcm)
	};
	// Energy -246, then bands so quiet that they come to nothing.
	let quiet = decode(&mono_noise(100, 0, &[])).unwrap();
	assert!(quiet.iter().any(|&x| x != 0.0));
	assert!(quiet.iter().all(|&x| x.abs() < 1e-20));
	// The first of them is already 2^-15 of the band before it.
	let one = decode(&mono_noise(255, 256, &[])).unwrap();
	let ten = decode(&mono_noise(255, 256, &[DOWN; 9])).unwrap();
	let peak = one.iter().fold(0.0f32, |a, x| a.max(x.abs()));
	assert!(peak > 1.0 && one.iter().zip(ten).all(|(a, b)| (a - b).abs() < peak / 4096.0));
	// 2^90 still leaves room for the transform. Two bands on, it is 2^120.
	assert!(
		decode(&mono_noise(255, 511, &[]))
			.unwrap()
			.iter()
			.any(|x| x.abs() > 1e20)
	);
	assert_eq!(decode(&mono_noise(255, 511, &[UP; 2])), Err(Error::Invalid));
	assert_eq!(decode(&mono_noise(255, 511, &[UP; 29])), Err(Error::Invalid));
}

#[test]
fn the_furthest_noise_energy_that_can_be_coded() {
	// Eight groups of 15 short bands at 16 kHz, all 60 below the last.
	let packet = |global, first, step| {
		let mut fields = vec![(0, 7), (global, 8), (2, 3), (0, 1), (15, 4), (0, 7)];
		// The section length escapes at seven.
		fields.extend([(13, 4), (7, 3), (7, 3), (1, 3)].repeat(8));
		fields.push((first, 9));
		fields.extend([step; 119]);
		fields.extend([(0, 3), (7, 3)]);
		packed(&fields)
	};
	let mut decoder = Decoder::new(&[0x14, 0x08]).unwrap();
	let mut pcm = [0.0; 4096];
	decoder.decode_interleaved(&packet(0, 0, DOWN), &mut pcm).unwrap();
	assert!(pcm.iter().all(|x| x.abs() < 1e-20));
	assert_eq!(
		decoder.decode_interleaved(&packet(255, 511, UP), &mut pcm),
		Err(Error::Invalid)
	);
}

#[test]
fn correlated_noise_survives_a_silent_channel() {
	// Noise in the third band. The quiet channel gets there in two steps
	// down, at energies from -466, where the gain is zero, to -211.
	let loud = [(200, 8), (0, 4), (2, 5), (13, 4), (1, 5), (256, 9), (0, 3)];
	let peak = |pcm: &[f32]| pcm.iter().fold(0.0f32, |a, x| a.max(x.abs()));
	let decode = |mask, left: &[(usize, usize)], right: &[(usize, usize)]| {
		let mut fields = vec![(1, 3), (0, 4), (1, 1), (6, 11), (mask, 2)];
		fields.extend(left);
		fields.extend(right);
		fields.push((7, 3));
		let (mut l, mut r) = ([0.0; 1024], [0.0; 1024]);
		let mut decoder = Decoder::new(STEREO).unwrap();
		decoder.decode_planar(&packed(&fields), &mut [&mut l, &mut r]).unwrap();
		(l, r)
	};
	let (l, r) = decode(0, &loud, &loud);
	assert_ne!(l, r);
	let expected = peak(&l);
	let (l, r) = decode(2, &loud, &loud);
	assert_eq!(l, r);
	for global in 0..=255 {
		let quiet = noise(global, 0, &[DOWN; 2]);
		let (l, r) = decode(2, &quiet, &loud);
		assert!(peak(&l) < 1e-10 && peak(&r) > expected / 4.0 && peak(&r) < expected * 4.0);
		let (l, r) = decode(2, &loud, &quiet);
		assert!(peak(&r) < 1e-10 && peak(&l) > expected / 4.0 && peak(&l) < expected * 4.0);
		// Both come to nothing.
		if global < 22 {
			let (l, r) = decode(2, &quiet, &quiet);
			assert!(l.iter().chain(&r).all(|x| x.abs() < 1e-20));
		}
	}
}

#[test]
fn intensity_position_has_no_limit_of_its_own() {
	// A pulse in the last of `bands` bands, each 60 further than the last.
	let decode = |bands: usize, step, pulse: usize| {
		let mut fields = vec![(1, 3), (0, 4), (1, 1), (2 * bands, 11), (0, 2)];
		fields.extend([(150, 8), (1, 4), (bands, 5), (0, bands)]);
		fields.push((pulse, 1));
		if pulse == 1 {
			fields.extend([(0, 2), (bands - 1, 6), (0, 5), (4, 4)]);
		}
		fields.extend([(0, 2), (0, bands)]);
		fields.extend([(150, 8), (15, 4), (bands, 5)]);
		fields.extend(vec![step; bands]);
		fields.extend([(0, 3), (7, 3)]);
		let (mut l, mut r) = ([0.0; 1024], [0.0; 1024]);
		let mut decoder = Decoder::new(STEREO).unwrap();
		decoder.decode_planar(&packed(&fields), &mut [&mut l, &mut r])?;
		assert_eq!(l.iter().any(|&x| x != 0.0), pulse == 1);
		Ok((l, r))
	};
	for bands in 1..=5 {
		let scale = 2.0f32.powi(15 * bands as i32);
		let (l, r) = decode(bands, UP, 1).unwrap();
		assert_eq!(r, l.map(|x| x / scale));
		let (l, r) = decode(bands, DOWN, 1).unwrap();
		assert_eq!(r, l.map(|x| x * scale));
	}
	// 2^-135 is zero, and 2^135 more than a sample can hold.
	assert_eq!(decode(9, UP, 1).unwrap().1, [0.0; 1024]);
	assert_eq!(decode(9, DOWN, 1), Err(Error::Invalid));
	// Unless there is nothing to scale.
	assert_eq!(decode(9, DOWN, 0).unwrap().1, [0.0; 1024]);
}

#[path = "data/he.rs"]
mod he;

#[test]
fn he_aac_channel_pair_and_parametric_stereo() {
	for mode in [0, 20, 34] {
		let raw = he::access_unit(mode);
		let mut implicit = Decoder::new(if mode == 0 { &[0x13, 0x10] } else { &[0x13, 0x08] }).unwrap();
		let mut explicit = Decoder::new(if mode == 0 {
			&[0x2b, 0x11, 0x88]
		} else {
			&[0xeb, 0x09, 0x88]
		})
		.unwrap();
		let mut pcm = [0.0; 4096];
		let (mut l, mut r) = ([0.0; 2048], [0.0; 2048]);
		for _ in 0..3 {
			assert_eq!(implicit.decode_interleaved(&raw, &mut pcm), Ok(2048));
			assert_eq!(explicit.decode_planar(&raw, &mut [&mut l, &mut r]), Ok(2048));
			assert_ne!(l, r);
			assert!(pcm.iter().all(|x| x.is_finite()));
			for (i, frame) in pcm.as_chunks::<2>().0.iter().enumerate() {
				assert_eq!(*frame, [l[i], r[i]]);
			}
		}
	}
}

/// One frame through SBR and parametric stereo, small enough for Miri.
#[test]
fn one_he_aac_v2_frame() {
	let mut decoder = Decoder::new(&[0xeb, 0x09, 0x88]).unwrap();
	let mut pcm = [0.0; 4096];
	assert_eq!(decoder.decode_interleaved(&he::access_unit(34), &mut pcm), Ok(2048));
	assert!(pcm.iter().any(|&x| x != 0.0));
}

#[test]
fn he_aac_extension_bounds_and_atomic_adts() {
	let frame = |mode| {
		let mut bytes = vec![0xff, 0xf1, 0x58, 0x40, 0, 0x1f, 0xfc];
		bytes.extend(he::access_unit(mode));
		grouped(&[&bytes], None)
	};
	let first = frame(20);
	let second = frame(34);
	let mut bad = second.clone();
	// Corrupt only the PS extension in the second block. Both AAC cores
	// and both ID_END markers still parse.
	let at = bad.len() - 5;
	bad[at] ^= 0xff;
	let config = AdtsConfig::parse(&first).unwrap();
	let mut a = AdtsDecoder::new(config);
	let mut b = AdtsDecoder::new(config);
	let mut out = [0.0; 8192];
	let mut expected = [0.0; 8192];
	a.decode_interleaved(&first, &mut out).unwrap();
	b.decode_interleaved(&first, &mut expected).unwrap();
	assert!(a.decode_interleaved(&grouped(&[&first, &bad], None), &mut out).is_err());
	assert_eq!(out, expected);
	for packet in [&second, &first] {
		// The core of each is one channel of 54 bits.
		let pair = grouped(&[packet, &second], Some(54));
		a.decode_interleaved(&pair, &mut out).unwrap();
		b.decode_interleaved(packet, &mut expected[..4096]).unwrap();
		b.decode_interleaved(&second, &mut expected[4096..]).unwrap();
		assert_eq!(out, expected);
	}
}

#[test]
fn fill_cannot_read_a_following_element_or_change_shape() {
	let mut pcm = [0.0; 4096];
	let mut mono = Decoder::new(&[0x13, 0x08]).unwrap();
	let short = packed(&[(0, 29), (6, 3), (1, 4), (0xd8, 8), (7, 3)]);
	assert_eq!(mono.decode_interleaved(&short, &mut pcm), Err(Error::Truncated));
	let mut absent = Decoder::new(MONO).unwrap();
	assert_eq!(
		absent.decode_interleaved(&he::access_unit(20), &mut pcm),
		Err(Error::Changed)
	);
	let orphan = packed(&[(6, 3), (1, 4), (0xd0, 8), (0, 29), (7, 3)]);
	assert_eq!(mono.decode_interleaved(&orphan, &mut pcm), Err(Error::Invalid));
	let mut downsampled = Decoder::new(&[0x2b, 0x0b, 0x08]).unwrap();
	assert_eq!(downsampled.config().rate, 24000);
	assert_eq!(downsampled.decode_interleaved(&he::access_unit(20), &mut pcm), Ok(1024));
}

#[test]
fn sbr_crc_covers_fill_bits_and_ps_respects_an_explicit_opt_out() {
	// Headerless data before the first header, padded with one set bit.
	// Dividing x^10 by the SBR generator gives the remainder 0x233.
	let packet = |padding| {
		packed(&[
			(0, 29),
			(6, 3),
			(2, 4),
			(14, 4),
			(0x233, 10),
			(0, 1),
			(padding, 1),
			(7, 3),
		])
	};
	let mut decoder = Decoder::new(&[0x13, 0x08, 0x56, 0xe5, 0x9d, 0x48, 0]).unwrap();
	let config = decoder.config();
	assert_eq!(
		(config.sbr, config.ps, config.channels),
		(Signal::Present, Signal::Absent, 1)
	);
	let mut pcm = [1.0; 2048];
	assert_eq!(decoder.decode_interleaved(&packet(0), &mut pcm), Err(Error::Invalid));
	assert_eq!(pcm, [1.0; 2048]);
	assert_eq!(decoder.decode_interleaved(&packet(1), &mut pcm), Ok(2048));
	assert_eq!(pcm, [0.0; 2048]);
	assert_eq!(
		decoder.decode_interleaved(&he::access_unit(20), &mut pcm),
		Err(Error::Changed)
	);
}

// Two tones in 48 kHz HE-AAC v2 by FDK AAC, with time deltas, and SBR and PS
// headers in only some units. Source in the harness README.
const HE_V2: &[u8] = include_bytes!("data/he-v2.aac");

/// The access units of `HE_V2` without their ADTS headers.
fn he_v2() -> Vec<&'static [u8]> {
	let mut stream = HE_V2;
	let mut units = Vec::new();
	while !stream.is_empty() {
		let header = parse_adts(stream).unwrap();
		let (packet, rest) = stream.split_at(usize::from(header.frame_bytes));
		units.push(&packet[usize::from(header.header_bytes)..]);
		stream = rest;
	}
	units
}

fn he_v2_decoder() -> Decoder {
	Decoder::new(&[0xeb, 0x09, 0x88]).unwrap()
}

#[test]
fn he_aac_v2_decodes_after_any_gap() {
	let units = he_v2();
	assert_eq!(units.len(), 10);
	let mut pcm = [0.0; 4096];
	for last in 0..units.len() {
		for next in 0..units.len() {
			let mut decoder = he_v2_decoder();
			for (i, unit) in units[..=last].iter().chain(&units[next..]).enumerate() {
				let result = decoder.decode_interleaved(unit, &mut pcm);
				assert_eq!(result, Ok(2048), "{last} then {next}, packet {i}");
				assert!(pcm.iter().all(|x| x.is_finite() && x.abs() < 2.0), "{last} then {next}");
			}
		}
	}
}

#[test]
fn a_damaged_packet_in_a_gap_changes_nothing() {
	let units = he_v2();
	let (mut a, mut b) = (he_v2_decoder(), he_v2_decoder());
	let (mut out, mut expected) = ([0.0; 4096], [0.0; 4096]);
	a.decode_interleaved(units[0], &mut out).unwrap();
	b.decode_interleaved(units[0], &mut expected).unwrap();
	// Cut within the core, which doesn't depend on the packets before it.
	assert!(a.decode_interleaved(&units[8][..units[8].len() / 4], &mut out).is_err());
	assert_eq!(out, expected);
	for unit in &units[8..] {
		assert_eq!(a.decode_interleaved(unit, &mut out), Ok(2048));
		assert_eq!(b.decode_interleaved(unit, &mut expected), Ok(2048));
		assert_eq!(out, expected);
	}
}

/// One mono SBR block with a flat envelope, either from `Ok(level)`, or with
/// each band 15 dB below that of the block before.
fn flat(header: bool, level: Result<usize, ()>) -> Vec<u8> {
	let mut fields = vec![(13, 4), (usize::from(header), 1)];
	if header {
		fields.extend([(0, 1), (4, 4), (14, 4), (0, 5), (2, 2), (0, 5)]);
	}
	fields.extend([(0, 1), (1, 5), (usize::from(level.is_err()), 1), (0, 1), (2, 2)]);
	match level {
		Ok(level) => fields.extend([(level, 7), (0, 22)]),
		Err(()) => fields.extend([(0b111_1111_1100, 11); 12]),
	}
	fields.extend([(9, 5), (0, 1), (0, 1)]);
	he::block(false, &packed(&fields))
}

#[test]
fn sbr_restarts_where_its_references_are_gone() {
	let play = |packets: &[Vec<u8>]| {
		let mut decoder = Decoder::new(&[0x2b, 0x09, 0x88]).unwrap();
		let mut pcm = [0.0; 4096];
		for (i, packet) in packets.iter().enumerate() {
			assert_eq!(decoder.decode_interleaved(packet, &mut pcm), Ok(2048), "packet {i}");
			assert!(pcm.iter().all(|x| x.is_finite()));
		}
		pcm
	};
	let first = flat(true, Ok(5));
	play(&[first.clone(), flat(false, Ok(36)), flat(false, Err(()))]);
	// Without the second block the third counts from 5 to below zero, with or
	// without a header. The band is back with the next that counts from nothing.
	for header in [false, true] {
		let gap = [first.clone(), flat(header, Err(()))];
		let next = [flat(false, Ok(36)), flat(false, Err(()))];
		play(&[&gap[..], &next].concat());
	}
}

#[test]
fn sbr_with_a_fault_of_its_own_is_rejected_after_a_gap() {
	let open = || Decoder::new(&[0x2b, 0x09, 0x88]).unwrap();
	let (mut a, mut b) = (open(), open());
	let (mut out, mut expected) = ([0.0; 4096], [0.0; 4096]);
	a.decode_interleaved(&flat(true, Ok(36)), &mut out).unwrap();
	b.decode_interleaved(&flat(true, Ok(36)), &mut expected).unwrap();
	// It has its own header, and counts from its own first band to below zero.
	let mut fields = vec![(13, 4), (1, 1), (0, 1), (4, 4), (14, 4), (0, 5), (2, 2), (0, 5)];
	fields.extend([
		(0, 1),
		(1, 5),
		(0, 2),
		(2, 2),
		(5, 7),
		(0b11_1111_1011, 10),
		(0, 20),
		(9, 5),
		(0, 2),
	]);
	let bad = he::block(false, &packed(&fields));
	assert_eq!(a.decode_interleaved(&bad, &mut out), Err(Error::Invalid));
	assert_eq!(out, expected);
	for packet in [flat(false, Err(())), flat(false, Ok(36))] {
		a.decode_interleaved(&packet, &mut out).unwrap();
		b.decode_interleaved(&packet, &mut expected).unwrap();
		assert_eq!(out, expected);
	}
}

/// ISO/IEC 14496-3 leaves parametric stereo open for a hierarchical AOT 5, and `mp4a.40.5` streams have it in their frames.
#[test]
fn hierarchical_sbr_leaves_parametric_stereo_possible() {
	let asc = [0x2b, 0x09, 0x88];
	let config = parse_config(&asc).unwrap();
	assert_eq!((config.sbr, config.ps), (Signal::Present, Signal::Possible));
	assert_eq!((config.core_rate, config.rate, config.channels), (24000, 48000, 2));
	assert_eq!(config.layout, Layout::Standard(SpeakerLayout::Mono));
	let mut decoder = Decoder::new(&asc).unwrap();
	let mut pcm = [0.0; 4096];
	// The same in both channels until a frame has parametric stereo.
	decoder.decode_interleaved(&flat(true, Ok(36)), &mut pcm).unwrap();
	assert!(pcm.iter().any(|&x| x != 0.0));
	assert!(pcm.as_chunks::<2>().0.iter().all(|s| s[0] == s[1]));
	decoder.decode_interleaved(&he::access_unit(20), &mut pcm).unwrap();
	assert!(pcm.as_chunks::<2>().0.iter().any(|s| s[0] != s[1]));
}

/// An SBR block with its lowest band at entry 4 of the rate's table, and one octave of linear bands.
fn octave(bands: usize) -> Vec<u8> {
	let mut fields = vec![(13, 4), (1, 1), (0, 1), (4, 4), (14, 4), (0, 5), (2, 2), (0, 5)];
	fields.extend([(0, 1), (1, 5), (0, 2), (2, 2), (36, 7)]);
	fields.extend(vec![(0, 2); bands - 1]);
	fields.extend([(9, 5), (0, 1), (0, 1)]);
	let sbr = packed(&fields);
	// A core of zeros, as the width of its first band depends on the rate.
	let mut unit = vec![(0, 29), (6, 3)];
	match sbr.len() {
		count @ ..15 => unit.push((count, 4)),
		count => unit.extend([(15, 4), (count - 14, 8)]),
	}
	unit.extend(sbr.iter().map(|&it| (usize::from(it), 8)));
	unit.push((7, 3));
	packed(&unit)
}

/// Every rate that a config can have finds its SBR tables by the same ranges as its core tables.
#[test]
fn sbr_takes_the_tables_of_the_nearest_rate() {
	// The lowest core rate of each range, the rate that it stands for, and how many bands the block has there.
	for (lowest, highest, nominal, bands) in [
		(4000, 9390, 8000, 20),
		(9391, 11501, 11025, 16),
		(11502, 13855, 12000, 14),
		(13856, 18782, 16000, 14),
		(18783, 23003, 22050, 12),
		(23004, 27712, 24000, 12),
		(27713, 37565, 32000, 10),
		(37566, 46008, 44100, 8),
		(46009, 55425, 48000, 8),
		(55426, 75131, 64000, 6),
		(75132, 92016, 88200, 6),
		(92017, 96000, 96000, 4),
	] {
		// Explicit rates, with SBR that keeps the rate, as twice the core's may be more than a config can say.
		let decode = |rate: usize| {
			let asc = packed(&[(5, 5), (15, 4), (rate, 24), (1, 4), (15, 4), (rate, 24), (2, 5), (0, 3)]);
			let mut decoder = Decoder::new(&asc).unwrap();
			assert_eq!(decoder.config().core_rate as usize, rate);
			let mut pcm = [0.0; 2048];
			for _ in 0..2 {
				assert_eq!(
					decoder.decode_interleaved(&octave(bands), &mut pcm),
					Ok(1024),
					"{rate} Hz"
				);
			}
			pcm
		};
		let expected = decode(nominal);
		assert!(expected.iter().any(|&x| x != 0.0), "{nominal} Hz");
		for rate in [lowest, highest] {
			assert_eq!(decode(rate), expected, "{rate} Hz");
		}
	}
	// 7350 Hz by its index, with implicit SBR.
	let mut decoder = Decoder::new(&[0x16, 0x08]).unwrap();
	assert_eq!((decoder.config().core_rate, decoder.config().rate), (7350, 14700));
	assert_eq!(decoder.decode_interleaved(&octave(20), &mut [0.0; 4096]), Ok(2048));
}
