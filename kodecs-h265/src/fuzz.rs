//! The fuzz target's body, which the tests also run over the fixtures.

use crate::{Parser, Sps, SpsMetadata, Units, Vps};

/// The byte budget: larger than any NAL unit a fuzz input holds.
const MAX_BYTES: usize = 1 << 24;

/// A 1280x720 Main x265 encode's SPS, which has a VUI.
pub(crate) const SPS: &[u8] = &[
	0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x5d, 0xa0,
	0x02, 0x80, 0x80, 0x2d, 0x16, 0x59, 0x59, 0xa4, 0x93, 0x2b, 0xc0, 0x5a, 0x02, 0x00, 0x00, 0x03, 0x00, 0x02, 0x00,
	0x00, 0x03, 0x00, 0x3c, 0x10,
];

/// Parses every NAL unit of an Annex B stream, checking what the parses must agree on.
pub fn stream(data: &[u8]) {
	let mut parser = Parser::new(MAX_BYTES);
	let mut units = Units::new(data);
	// The independent slice segment a dependent one inherits from.
	let mut independent = None;
	while let Ok(Some(nalu)) = units.next(MAX_BYTES) {
		match nalu.kind() {
			32 => {
				let _ = Vps::parse(&nalu);
				let _ = parser.parse_vps(&nalu);
			}
			33 => {
				let metadata = SpsMetadata::parse(&nalu);
				if let Ok(sps) = Sps::parse(&nalu) {
					let metadata = metadata.expect("a complete SPS has metadata");
					assert_eq!(metadata.seq_parameter_set_id, sps.seq_parameter_set_id);
					assert_eq!(metadata.pic_width_in_luma_samples, sps.pic_width_in_luma_samples);
				}
				let _ = parser.parse_sps(&nalu);
			}
			34 => {
				let _ = parser.parse_pps(&nalu);
			}
			_ if nalu.is_slice() => {
				let bits = 8 * nalu.data().len();
				let Ok(mut slice) = parser.parse_slice(&nalu) else {
					continue;
				};
				let header = &slice;
				assert!(
					(header.header_bit_size as usize) < bits,
					"slice data follows the header"
				);
				if !header.dependent_slice_segment_flag {
					independent = Some(slice);
				} else if let Some(header) = &independent {
					slice.inherit(header).expect("memory for a slice header");
					assert_eq!(slice.type_, header.type_);
				}
			}
			_ => {}
		}
	}
}

/// Reads the slice data of every picture of an Annex B stream, checking that what parses holds together.
#[cfg(feature = "decode")]
pub fn decode(data: &[u8]) {
	use crate::decode::{CodingTreeUnit, Mode, Picture, Reconstruction, SliceData};

	let mut parser = Parser::new(MAX_BYTES);
	let mut units = Units::new(data);
	let mut unit = CodingTreeUnit::new().expect("memory for a coding tree unit");
	let mut picture = None;
	let mut samples = None;
	while let Ok(Some(nalu)) = units.next(MAX_BYTES) {
		let Ok(crate::Unit::Slice { nalu, header, sps, pps }) = parser.parse_unit(nalu, nalu.data().len()) else {
			continue;
		};
		if header.first_slice_segment_in_pic_flag {
			picture = Picture::new(&sps, &pps).ok();
			assert!(picture.is_none() || sps.check_decoder_scope().is_ok());
			samples = Reconstruction::new(&sps, &pps).ok();
			assert_eq!(picture.is_some(), samples.is_some());
		}
		let Some(picture) = &mut picture else { continue };
		let Ok(data) = SliceData::new(&nalu, &header) else {
			continue;
		};
		let Ok(mut segment) = picture.segment(&data) else {
			continue;
		};
		while let Ok(true) = segment.read(&mut unit) {
			if let Some(samples) = &mut samples {
				// What parses is in its picture, so nothing but inter prediction stops it.
				let inter = unit
					.coding_units()
					.any(|it| matches!(it.mode, Mode::Inter | Mode::Skip));
				assert_eq!(samples.unit(&unit).is_err(), inter);
			}
			let size = sps.ctb_size_y;
			let (left, top) = (unit.column() * size, unit.row() * size);
			let (width, height) = (
				u32::from(sps.pic_width_in_luma_samples),
				u32::from(sps.pic_height_in_luma_samples),
			);
			let mut covered = 0;
			for it in unit.coding_units() {
				let size = 1 << it.log2_size;
				assert!(left + u32::from(it.x) + size <= width && top + u32::from(it.y) + size <= height);
				assert!((0..=51).contains(&it.qp) && it.luma_modes.iter().all(|&mode| mode < 35));
				covered += size * size;
			}
			assert_eq!(covered, size.min(width - left) * size.min(height - top));
			let samples: usize = unit
				.coding_units()
				.filter(|it| it.mode == Mode::Pcm)
				.map(|it| 3 << (2 * it.log2_size) >> 1)
				.sum();
			assert_eq!(unit.samples().len(), samples);
			let mut levels = unit.levels();
			for it in unit.transform_units() {
				for (component, &count) in it.counts.iter().enumerate() {
					let log2_size = if component == 0 {
						it.log2_size
					} else {
						(it.log2_size - 1).max(2)
					};
					for _ in 0..count {
						let level = levels.next().expect("a level for each that is counted");
						assert!(
							level.value != 0 && (level.at & 31) >> log2_size == 0 && level.at >> 5 >> log2_size == 0
						);
					}
				}
			}
			assert_eq!(levels.count(), 0);
		}
	}
}

/// Predicts a block and adds a residual to it with the kernels, checking both against their scalar twins.
///
/// The first bytes choose the block, the next its neighbours and the rest its levels.
#[cfg(feature = "decode")]
pub fn kernels(data: &[u8]) {
	use crate::ScalingLists;
	use crate::decode::{Coefficient, Factors, Kind, LINE, Residual, predict, scalar};

	let Some((&[size, mode, flags, qp, a, b, c, d, e], rest)) = data.split_first_chunk() else {
		return;
	};
	let log2_size = 2 + u32::from(size % 4);
	let (n, mode, qp) = (1 << log2_size, mode % 35, qp % 52);
	let (luma, strong, listed) = (flags & 1 != 0, flags & 2 != 0, flags & 4 != 0);
	let available = u64::from_le_bytes([a, b, c, d, e, 0, 0, 0]);
	let mut line = [0; LINE];
	let (neighbours, levels) = rest.split_at(rest.len().min(LINE));
	line[..neighbours.len()].copy_from_slice(neighbours);

	// What surrounds the block must stay.
	let stride = n + 3;
	let mut samples = vec![7; stride * n];
	assert!(predict(
		&mut samples,
		stride,
		&line,
		available,
		log2_size,
		mode,
		luma,
		strong
	));
	let known: Vec<_> = (0..=4 * n)
		.map(|at| {
			// The corner is a unit of its own between the others.
			let unit = if at <= 2 * n { at / 4 } else { at.div_ceil(4) };
			(available >> unit & 1 != 0).then_some(line[at])
		})
		.collect();
	let mut expected = scalar::predict(&known, mode, luma, strong);
	let compare = |samples: &[u8], expected: &[u8], what: &str| {
		for (row, expected) in samples.chunks(stride).zip(expected.chunks(n)) {
			assert_eq!(
				&row[..n],
				expected,
				"{what} of {n}, mode {mode}, flags {flags}, qp {qp}"
			);
			assert_eq!(row[n..], [7; 3]);
		}
	};
	compare(&samples, &expected, "prediction");

	let kind = match flags >> 3 & 3 {
		1 if n == 4 => Kind::Sine,
		2 => Kind::Skip,
		3 => Kind::Bypass,
		_ => Kind::Cosine,
	};
	let matrix = usize::from(flags >> 5) % 6;
	let lists = ScalingLists::inferred();
	let factors = Factors::new(&lists);
	let mut residual = Residual::new();
	// A block before this one leaves nothing.
	residual.start(5);
	residual.set(33, 1000);
	residual.start(log2_size);
	let mut coefficients = vec![0; n * n];
	for level in levels.as_chunks::<4>().0 {
		let (x, y) = (usize::from(level[0]) % n, usize::from(level[1]) % n);
		let at = (y << 5 | x) as u16;
		let value = i16::from_le_bytes([level[2], level[3]]);
		coefficients[y * n + x] = if kind == Kind::Bypass {
			residual.set(at, value);
			value
		} else {
			let factor = if listed { factors.at(log2_size, matrix, at) } else { 16 };
			if listed {
				assert_eq!(factor, scalar::factor(&lists, n, matrix, x, y));
			}
			residual.scale(Coefficient { at, value }, factor, qp);
			scalar::scaled(value, factor, qp, log2_size)
		};
	}
	residual.invert(kind);
	assert!(residual.add(&mut samples, stride));
	for (sample, residual) in expected.iter_mut().zip(scalar::residual(&coefficients, n, kind)) {
		*sample = (i32::from(*sample) + residual).clamp(0, 255) as u8;
	}
	compare(&samples, &expected, "residual");
}

#[cfg(test)]
mod tests {
	/// The fuzz body's checks hold over every fixture.
	#[test]
	fn fixtures() {
		for name in crate::tests::FIXTURES {
			super::stream(&crate::tests::fixture(name));
			#[cfg(feature = "decode")]
			super::decode(&crate::tests::fixture(name));
		}
	}

	/// Replays the inputs committed under `fuzz/regressions/`, so a crash the fuzzer
	/// found stays fixed on the stable toolchain.
	#[test]
	fn regressions() {
		regression("h265", super::stream);
		#[cfg(feature = "decode")]
		regression("h265_decode", super::decode);
		#[cfg(feature = "decode")]
		regression("h265_kernels", super::kernels);
	}

	fn regression(target: &str, run: fn(&[u8])) {
		let dir = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
			.join("fuzz/regressions")
			.join(target);
		// Skip only a missing directory, so an unreadable one fails instead of passing empty.
		if !dir.try_exists().expect("could not check the regression directory") {
			return;
		}
		for entry in std::fs::read_dir(&dir).expect("could not read the regression directory") {
			let path = entry.expect("could not read the regression directory").path();
			run(&std::fs::read(&path).expect("could not read a regression input"));
		}
	}
}
