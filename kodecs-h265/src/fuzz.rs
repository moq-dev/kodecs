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
	use crate::decode::{CodingTreeUnit, Mode, Picture, SliceData};

	let mut parser = Parser::new(MAX_BYTES);
	let mut units = Units::new(data);
	let mut unit = CodingTreeUnit::new().expect("memory for a coding tree unit");
	let mut picture = None;
	while let Ok(Some(nalu)) = units.next(MAX_BYTES) {
		let Ok(crate::Unit::Slice { nalu, header, sps, pps }) = parser.parse_unit(nalu, nalu.data().len()) else {
			continue;
		};
		if header.first_slice_segment_in_pic_flag {
			picture = Picture::new(&sps, &pps).ok();
			assert!(picture.is_none() || sps.check_decoder_scope().is_ok());
		}
		let Some(picture) = &mut picture else { continue };
		let Ok(data) = SliceData::new(&nalu, &header) else {
			continue;
		};
		let Ok(mut segment) = picture.segment(&data) else {
			continue;
		};
		while let Ok(true) = segment.read(&mut unit) {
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
