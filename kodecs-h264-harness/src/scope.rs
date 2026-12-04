//! Which streams kodecs-h264 decodes, as `conformance.txt` chose its streams.

use kodecs_h264::{NaluType, Parser, Profile, SliceType, Unit};

use crate::split::nal_units;

/// Whether `stream` is in kodecs-h264's scope: every SPS Baseline, Main, or High profile, or
/// Extended keeping to Constrained Baseline, and within `Sps::check_decoder_scope` (progressive
/// 8-bit 4:2:0 without transform bypass, within its level); every PPS one slice group; and no
/// slice data partitions or SP or SI slices. SVC and MVC units are in scope, since kodecs-h264
/// and FFmpeg skip them to decode the base layer.
///
/// kodecs-h264's parser refuses slice groups. A parameter set that fails to parse leaves the
/// stream out, since its scope is unknown; a slice that fails to parse is the decoder's error to
/// report, not a question of scope.
pub fn in_scope(stream: &[u8]) -> bool {
	let mut parser = Parser::new(stream.len());
	nal_units(stream).all(|(_, nal)| match NaluType::new(nal[0] & 0x1f) {
		NaluType::Sps => match parser.parse(nal) {
			Ok(Unit::Sps(sps)) => {
				let profile = match sps.profile {
					Profile::Baseline | Profile::Main | Profile::High => true,
					// constraint_set0_flag and constraint_set1_flag: Constrained Baseline.
					Profile::Extended => sps.constraint_flags & 0xc0 == 0xc0,
					_ => false,
				};
				profile && sps.check_decoder_scope().is_ok()
			}
			_ => false,
		},
		NaluType::Pps => parser.parse(nal).is_ok(),
		NaluType::Slice | NaluType::SliceIdr => !matches!(
			parser.parse(nal),
			Ok(Unit::Slice { header, .. }) if matches!(header.slice_type, SliceType::Sp | SliceType::Si)
		),
		NaluType::SliceDpa | NaluType::SliceDpb | NaluType::SliceDpc => false,
		_ => true,
	})
}

/// Whether `stream` is in [`in_scope`] and uses only the tools kodecs-h264's decoder has so
/// far, Constrained Baseline's: CAVLC, I and P slices, flat scaling, no weighted prediction,
/// and no 8x8 transform, each judged by the parameter sets its slices use. The decoder refuses
/// the rest of [`in_scope`] with `Unsupported`.
pub fn in_baseline(stream: &[u8]) -> bool {
	if !in_scope(stream) {
		return false;
	}
	let mut parser = Parser::new(stream.len());
	nal_units(stream).all(|(_, nal)| match parser.parse(nal) {
		Ok(Unit::Slice { header, sps, pps, .. }) => {
			let p = header.slice_type == SliceType::P;
			sps.scaling.is_none()
				&& !pps.entropy_coding_mode
				&& !pps.transform_8x8_mode
				&& pps.scaling.is_none()
				&& (header.slice_type == SliceType::I || p)
				&& !(p && pps.weighted_pred)
		}
		_ => true,
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	const FIXTURES: [&str; 6] = [
		"bframes_64x64_pattern_30f.h264",
		"idr_64x64_blue_2f.h264",
		"main_64x64_yellow_5f.h264",
		"main_poc0_64x64_pattern_5f.h264",
		"seq_100x66_pattern_5f.h264",
		"seq_64x64_pattern_5f.h264",
	];

	fn fixture(name: &str) -> Vec<u8> {
		std::fs::read(format!(
			"{}/../kodecs-h264/tests/data/{name}",
			env!("CARGO_MANIFEST_DIR")
		))
		.unwrap()
	}

	#[test]
	fn fixtures() {
		for name in FIXTURES {
			assert!(in_scope(&fixture(name)), "{name}");
		}
	}

	/// Which SPSes and units take the whole stream out.
	#[test]
	fn out_of_scope() {
		let stream = fixture("idr_64x64_blue_2f.h264");
		let (_, sps) = nal_units(&stream)
			.find(|(_, nal)| NaluType::new(nal[0] & 0x1f) == NaluType::Sps)
			.unwrap();
		assert!(
			matches!(sps[1], 66 | 77),
			"the fixture's SPS has no High-profile syntax"
		);
		let profile_idc = sps.as_ptr() as usize - stream.as_ptr() as usize + 1;

		// The same SPS as Extended profile, whose syntax Baseline and Main share, in scope only
		// while constraint_set0_flag and constraint_set1_flag keep it to Constrained Baseline.
		assert_eq!(
			stream[profile_idc + 1] & 0xc0,
			0xc0,
			"the fixture is Constrained Baseline"
		);
		let mut extended = stream.clone();
		extended[profile_idc] = 88;
		assert!(in_scope(&extended), "Constrained Baseline as Extended");
		extended[profile_idc + 1] &= !0x40;
		assert!(!in_scope(&extended), "Extended profile");

		// A field-coded High 4:4:4 SPS (moq-mux's 320x240 one) before the stream.
		let mut field = vec![
			0, 0, 0, 1, 0x67, 0xf4, 0x00, 0x15, 0x91, 0x9d, 0x02, 0x82, 0x1f, 0x89, 0xc0, 0x44, 0x00, 0x00, 0x03, 0x00,
			0x04, 0x00, 0x00, 0x03, 0x00, 0xca, 0x7c, 0x50, 0xaa, 0x80,
		];
		field.extend_from_slice(&stream);
		assert!(!in_scope(&field), "interlaced 4:4:4");

		// A data partition A NAL unit's header, with a byte of payload.
		let mut partitioned = stream.clone();
		partitioned.extend_from_slice(&[0, 0, 1, 0x62, 0x80]);
		assert!(!in_scope(&partitioned), "data partitioning");

		// SVC and MVC units, each a header and a byte, leave the base layer in scope.
		for (header, what) in [(0x6e, "prefix"), (0x74, "extension slice"), (0x6f, "subset SPS")] {
			let mut extended = stream.clone();
			extended.extend_from_slice(&[0, 0, 1, header, 0x80]);
			assert!(in_scope(&extended), "{what}");
		}

		// The parser takes these, but the decoder refuses them: MBAFF, High 10, and a frame over
		// its level's side limit.
		for name in [
			"mbaff_64x64_8f.h264",
			"high10_64x64_6f.h264",
			"overlevel_512x16_4f.h264",
		] {
			assert!(!in_scope(&fixture(name)), "{name}");
		}
	}

	/// An SP or SI slice takes the stream out, though the parser takes its header.
	#[test]
	fn switching_slices() {
		let stream = fixture("seq_64x64_pattern_5f.h264");
		let mut parser = Parser::new(stream.len());
		let (nal, mut header, sps, pps) = nal_units(&stream)
			.find_map(|(_, nal)| match parser.parse(nal).unwrap() {
				Unit::Slice { nal, header, sps, pps } if header.slice_type == SliceType::P => {
					Some((nal, header, sps, pps))
				}
				_ => None,
			})
			.unwrap();

		for (slice_type, raw) in [(SliceType::Sp, 3), (SliceType::Si, 4)] {
			header.slice_type = slice_type;
			header.slice_type_raw = raw;
			let mut switching = stream.clone();
			switching.extend_from_slice(&[0, 0, 1]);
			header.write(nal, &sps, &pps, &mut switching).unwrap();
			switching.push(0x80);
			assert!(!in_scope(&switching), "{slice_type:?}");
		}
	}
}
