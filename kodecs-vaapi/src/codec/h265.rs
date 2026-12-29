// Copyright 2023 The ChromiumOS Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

pub mod dpb;
pub mod picture;

/// Main, 8-bit 4:2:0, 64x64. Parameter sets and IDR prefix from main_64x64_bframes_10f.h265.
#[cfg(test)]
pub(crate) fn test_sets() -> (kodecs_h265::Sps, kodecs_h265::SliceHeader) {
	use kodecs_h265::{Nalu, Parser, Unit};
	let mut parser = Parser::new(usize::MAX);
	let sps = Nalu::new(
		&[
			0x42, 0x01, 0x01, 0x01, 0x60, 0, 0, 3, 0, 0x90, 0, 0, 3, 0, 0, 3, 0, 0x1e, 0xa0, 0x20, 0x81, 0x05, 0x96,
			0x56, 0x59, 0x24, 0xca, 0xf0, 0x16, 0x80, 0x80, 0, 0, 3, 0, 0x80, 0, 0, 0x0f, 4,
		],
		usize::MAX,
	)
	.unwrap();
	let sps = match parser.parse_unit(sps, sps.data().len()).unwrap() {
		Unit::Sps { sps, .. } => sps,
		_ => unreachable!(),
	};
	let pps = Nalu::new(&[0x44, 1, 0xc1, 0x72, 0xb4, 0x22, 0x40], usize::MAX).unwrap();
	assert!(matches!(
		parser.parse_unit(pps, pps.data().len()).unwrap(),
		Unit::Pps { .. }
	));
	let idr = Nalu::new(&[0x28, 1, 0xaf, 8, 0x60, 0xbd, 0xb0, 0x3f, 0x23, 0x0c], usize::MAX).unwrap();
	let header = match parser.parse_unit(idr, idr.data().len()).unwrap() {
		Unit::Slice { header, .. } => header,
		_ => unreachable!(),
	};
	((*sps).clone(), header)
}
