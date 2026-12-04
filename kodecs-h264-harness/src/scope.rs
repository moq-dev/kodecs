//! Which streams kodecs-h264 decodes, as `conformance.txt` chose its streams.

use kodecs_h264::{NaluType, Parser, Profile, Unit};

use crate::split::nal_units;

/// Whether `stream` is in kodecs-h264's scope: every SPS Baseline, Main, or High profile, 4:2:0,
/// 8-bit, and frames only; every PPS one slice group; and no slice data partitions or SVC and
/// MVC units, which FFmpeg skips to decode the base layer but kodecs-h264 refuses.
///
/// kodecs-h264's parser refuses the other chroma formats and bit depths, field coding, and slice
/// groups. A parameter set that fails to parse leaves the stream out, since its scope is unknown.
pub fn in_scope(stream: &[u8]) -> bool {
	let mut parser = Parser::new(stream.len());
	nal_units(stream).all(|(_, nal)| match NaluType::new(nal[0] & 0x1f) {
		NaluType::Sps => match parser.parse(nal) {
			Ok(Unit::Sps(id)) => parser
				.sps(id)
				.is_some_and(|sps| matches!(sps.profile, Profile::Baseline | Profile::Main | Profile::High)),
			_ => false,
		},
		NaluType::Pps => parser.parse(nal).is_ok(),
		NaluType::SliceDpa
		| NaluType::SliceDpb
		| NaluType::SliceDpc
		| NaluType::PrefixUnit
		| NaluType::SubsetSps
		| NaluType::DepthSps
		| NaluType::SliceExt
		| NaluType::SliceDepth => false,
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

	/// One out-of-scope SPS, data partition, or SVC or MVC unit takes the whole stream out.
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

		// The same SPS as Extended profile, whose syntax Baseline and Main share.
		let mut extended = stream.clone();
		extended[profile_idc] = 88;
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

		// An MVC extension slice (type 20) and a subset SPS (type 15), each a header and a byte.
		for (header, what) in [(0x74, "extension slice"), (0x6f, "subset SPS")] {
			let mut extended = stream.clone();
			extended.extend_from_slice(&[0, 0, 1, header, 0x80]);
			assert!(!in_scope(&extended), "{what}");
		}
	}
}
