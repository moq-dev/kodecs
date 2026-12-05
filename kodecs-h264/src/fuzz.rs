//! The fuzz targets' bodies: `stream`, which the tests also run over the fixtures, and
//! `kernels`.

pub use crate::decode::{Memory, kernels};
use crate::{Nalu, NaluHeader, NaluType, Parser, Pps, SliceHeader, Sps, SpsMetadata, Unit, escape, unescape};

/// The raw NAL budget: larger than any level's, so the levels bound what parses.
const MAX_BYTES: usize = 1 << 24;

/// Parses every NAL unit of an Annex B stream, checking that each SPS, PPS, and slice header
/// that parses writes back out to the same values.
pub fn stream(data: &[u8]) {
	let mut parser = Parser::new(MAX_BYTES);
	let mut stream = data;
	while !stream.is_empty() {
		let nal = match Nalu::next(&mut stream, parser.max_nal_bytes()) {
			Ok(Some(nal)) => nal,
			Ok(None) | Err(_) => break,
		};
		let mut raw = vec![nal.header.ref_idc << 5 | nal.header.type_.value()];
		raw.extend_from_slice(nal.payload);
		if nal.header.type_ == NaluType::Sps {
			let _ = SpsMetadata::parse(&raw, MAX_BYTES);
		}
		match parser.parse(&raw) {
			Ok(Unit::Sps(sps)) => {
				assert_eq!(parser.sps(sps.id), Some(&sps), "the SPS is stored");
				self::sps(&sps)
			}
			Ok(Unit::Pps(pps)) => {
				assert_eq!(parser.pps(pps.id), Some(&pps), "the PPS is stored");
				let sps = parser.sps(pps.sps_id).expect("the PPS's SPS");
				let mut check = Parser::new(MAX_BYTES);
				let mut out = Vec::new();
				sps.write(3, &mut out).expect("a parsed SPS writes");
				pps.write(nal.header.ref_idc, &mut out).expect("a parsed PPS writes");
				let mut written = &out[..];
				check.next(&mut written).expect("the SPS reads back");
				assert_eq!(
					check.next(&mut written),
					Ok(Some(Unit::Pps(pps))),
					"the PPS round trips"
				);
			}
			Ok(Unit::Slice {
				nal: parsed,
				header,
				sps,
				pps,
			}) => {
				assert_eq!(parsed, nal.header, "the slice keeps its NAL header");
				slice(nal.header, header, &sps, &pps)
			}
			Ok(Unit::Other(_)) | Err(_) => {}
		}
	}
}

fn sps(sps: &Sps) {
	let mut out = Vec::new();
	sps.write(3, &mut out).expect("a parsed SPS writes");
	assert_eq!(
		Sps::parse(&out[4..], MAX_BYTES).as_ref(),
		Ok(sps),
		"the SPS round trips"
	);
}

fn slice(nal: NaluHeader, header: SliceHeader, sps: &Sps, pps: &Pps) {
	let mut out = Vec::new();
	let padding = header
		.write(nal, sps, pps, &mut out)
		.expect("a parsed slice header writes");
	let mut rbsp = unescape(&out[5..], MAX_BYTES).expect("the written header unescapes");
	let bits = 8 + rbsp.len() * 8 - usize::from(padding);
	// Stand-in slice data: a set bit where the padding starts, then the stop bit.
	let last = rbsp.len() - 1;
	match padding {
		0 => rbsp.push(0xc0),
		1 => {
			rbsp[last] |= 1;
			rbsp.push(0x80);
		}
		n => rbsp[last] |= 3 << (n - 2),
	}
	let mut written = vec![out[4]];
	escape(&rbsp, &mut written);

	let mut check = Parser::new(MAX_BYTES);
	let mut sets = Vec::new();
	sps.write(3, &mut sets).expect("a parsed SPS writes");
	pps.write(3, &mut sets).expect("a parsed PPS writes");
	let mut sets = &sets[..];
	check.next(&mut sets).expect("the SPS reads back");
	check.next(&mut sets).expect("the PPS reads back");
	match check.parse(&written) {
		Ok(Unit::Slice { header: reparsed, .. }) => {
			assert_eq!(reparsed.header_bit_size, bits, "the header ends where the writer says");
			// An unneeded override or weight flag in the input changes the size, not the values.
			let without_size = |mut h: SliceHeader| {
				h.header_bit_size = 0;
				h
			};
			assert_eq!(
				without_size(reparsed),
				without_size(header),
				"the slice header round trips"
			);
		}
		other => panic!("the written slice header reads back: {other:?}"),
	}
}

#[cfg(test)]
mod tests {
	/// Every fixture parses whole, and round trips.
	#[test]
	fn fixtures() {
		for name in super::super::tests::FIXTURES {
			let data = std::fs::read(format!("{}/tests/data/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap();
			super::stream(&data);
		}
	}

	/// Replays the inputs committed under `fuzz/regressions/stream/`, so a crash the fuzzer
	/// found stays fixed on the stable toolchain.
	#[test]
	fn regressions() {
		let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/regressions/stream");
		// The published crate leaves out `fuzz/`. Skip only a missing directory, so an unreadable
		// one fails instead of passing empty.
		if !dir.try_exists().expect("could not check the regression directory") {
			return;
		}
		for entry in std::fs::read_dir(&dir).expect("could not read the regression directory") {
			let path = entry.expect("could not read the regression directory").path();
			super::stream(&std::fs::read(&path).expect("could not read a regression input"));
		}
	}
}
