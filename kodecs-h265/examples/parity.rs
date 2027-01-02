//! Run the kernels and the whole decoder on native Rust and bare WebAssembly.
//!
//! Those of intra prediction, residuals and the loop filters must write the same samples: the crate's tests compare the native ones with their
//! scalar twins, which the digest carries over to WebAssembly. Those of inter prediction are compared with their twins here.
#![forbid(unsafe_code)]

use kodecs_h265::internals::mc::*;

#[path = "../src/decode/mc/check.rs"]
mod check;

/// FNV-1a of the samples of every block, and of every filtered edge.
const DIGEST: u64 = 220_855_343_955_354_024;
const FILTER_DIGEST: u64 = 1_694_397_648_117_091_083;

/// Streams, and FNV-1a of the pictures that the decoder outputs of each. kodecs-h264-reference compares those with FFmpeg's.
const STREAMS: [(&[u8], u64); 3] = [
	(
		include_bytes!("../tests/data/main_64x64_bframes_10f.h265"),
		4_425_735_112_652_215_522,
	),
	(
		include_bytes!("../tests/data/main_64x64_weightp_8f.h265"),
		15_437_232_147_335_736_130,
	),
	(
		include_bytes!("../tests/data/main_200x130_wpp_slices_5f.h265"),
		17_135_603_915_220_849_247,
	),
];

/// Decodes every stream whole.
fn decoder() {
	use kodecs_h265::{Decoder, Units, au_boundary};

	for (stream, wanted) in STREAMS {
		let mut decoder = Decoder::new();
		let mut digest = 0xcbf2_9ce4_8422_2325_u64;
		let mut receive = |decoder: &mut Decoder| {
			while let Some(picture) = decoder.next_picture() {
				let planes = picture.planes();
				for sample in [planes.y, planes.cb, planes.cr]
					.iter()
					.flat_map(|it| it.rows())
					.flatten()
				{
					digest = (digest ^ u64::from(*sample)).wrapping_mul(0x100_0000_01b3);
				}
			}
		};
		let (mut access_unit, mut has_slice) = (Vec::new(), false);
		let mut units = Units::new(stream);
		while let Some(nalu) = units.next(stream.len()).unwrap() {
			let (starts, is_slice) = au_boundary(nalu.data()).unwrap();
			if starts && has_slice {
				assert_eq!(decoder.decode_access_unit(&access_unit, 0).unwrap().lost, None);
				receive(&mut decoder);
				access_unit.clear();
				has_slice = false;
			}
			has_slice |= is_slice;
			access_unit.extend([0, 0, 1]);
			access_unit.extend(nalu.data());
		}
		assert_eq!(decoder.decode_access_unit(&access_unit, 0).unwrap().lost, None);
		decoder.flush();
		receive(&mut decoder);
		assert_eq!(digest, wanted);
	}
}

/// Every size and mode of luma and chroma, with each kind of residual that has one.
fn intra() {
	use kodecs_h265::ScalingLists;
	use kodecs_h265::internals::{Coefficient, Factors, Kind, LINE, Residual, predict};

	let mut digest = 0xcbf2_9ce4_8422_2325_u64;
	let mut state = 265_u64;
	let mut random = || {
		state = state
			.wrapping_mul(0x5851_f42d_4c95_7f2d)
			.wrapping_add(0x1405_7b7e_f767_814f);
		state >> 32
	};
	let factors = Factors::new(&ScalingLists::inferred());
	let mut residual = Residual::new();
	for index in 0..4 * 35 * 8_u32 {
		let (log2_size, mode, luma) = (2 + index % 4, (index / 4 % 35) as u8, index / 140 % 2 == 0);
		let n = 1 << log2_size;
		// Half of the lines are flat enough for the strong filter.
		let spread = if index / 280 % 2 == 0 { 4 } else { 256 };
		let line: [u8; LINE] = std::array::from_fn(|_| (random() % spread) as u8);
		let available = if random() % 2 == 0 { u64::MAX } else { random() };
		let mut samples = vec![0; n * n];
		assert!(predict(&mut samples, n, &line, available, log2_size, mode, luma, true));
		residual.start(log2_size);
		for _ in 0..random() % 40 {
			let at = ((random() as usize % n) << 5) | (random() as usize % n);
			let level = Coefficient {
				at: at as u16,
				value: random() as i16 >> (random() % 16),
			};
			let factor = factors.at(log2_size, random() as usize % 6, level.at);
			residual.scale(level, factor, (random() % 52) as u8);
		}
		residual.invert(match random() % 4 {
			0 if n == 4 => Kind::Sine,
			1 => Kind::Skip,
			2 => Kind::Bypass,
			_ => Kind::Cosine,
		});
		assert!(residual.add(&mut samples, n));
		for sample in samples {
			digest = (digest ^ u64::from(sample)).wrapping_mul(0x100_0000_01b3);
		}
	}
	assert_eq!(digest, DIGEST);
}

/// Edges from flat to steep with every pair of limits, and samples with every kind of offset.
fn filters() {
	use kodecs_h265::internals::{deblock_edge, deblock_limits, sao_samples};

	let mut digest = 0xcbf2_9ce4_8422_2325_u64;
	let mut state = 872_u64;
	let mut random = || {
		state = state
			.wrapping_mul(0x5851_f42d_4c95_7f2d)
			.wrapping_add(0x1405_7b7e_f767_814f);
		state >> 32
	};
	for index in 0..52 * 200_u64 {
		let (base, spread, step) = (random() % 256, 1 + random() % (1 << (index % 9)), random() % 24);
		let mut samples = [0_u8; 48];
		for (at, sample) in samples.iter_mut().enumerate() {
			let side = if at < 16 { 0 } else { step };
			*sample = (base + side + random() % spread).min(255) as u8;
		}
		let edge = std::array::from_fn(|row| std::array::from_fn(|lane| samples[4 * row + lane]));
		let offset = |value: u64| (value % 13) as i8 - 6;
		let (beta, tc) = deblock_limits(
			(index % 52) as u8,
			offset(random()),
			offset(random()),
			1 + (index / 52 % 2) as u8,
		);
		let [center, a, b] = std::array::from_fn(|row| std::array::from_fn(|lane| samples[16 * row + lane]));
		let offsets = std::array::from_fn(|_| (random() % 15) as i8 - 7);
		let band = (index % 2 == 0).then_some((random() % 32) as u8);
		let filtered = [false, true].map(|chroma| deblock_edge(edge, beta, tc, chroma));
		let offset = sao_samples(center, a, b, band, offsets);
		for sample in filtered.iter().flatten().flatten().chain(&offset) {
			digest = (digest ^ u64::from(*sample)).wrapping_mul(0x100_0000_01b3);
		}
	}
	assert_eq!(digest, FILTER_DIGEST);
}

fn main() {
	intra();
	filters();
	decoder();
	check::sweep();
}

#[test]
fn parity() {
	intra();
	filters();
	decoder();
	check::sweep();
}
