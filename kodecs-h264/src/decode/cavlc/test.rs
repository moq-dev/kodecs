use crate::decode::tables::{COEFF_TOKEN, RUN_BEFORE, TOTAL_ZEROS, TOTAL_ZEROS_DC};
use crate::{BitReader, Error};

#[test]
fn every_vlc_lookahead_matches_linear_scan() {
	for (index, table) in COEFF_TOKEN
		.iter()
		.map(<[_; 68]>::as_slice)
		.chain(TOTAL_ZEROS[1..].iter().map(<[_; 16]>::as_slice))
		.chain(TOTAL_ZEROS_DC[1..].iter().map(<[_; 4]>::as_slice))
		.chain(RUN_BEFORE[1..].iter().map(<[_; 15]>::as_slice))
		.enumerate()
	{
		for bits in 0..=u16::MAX {
			let data = bits.to_be_bytes();
			let mut r = BitReader::new(&data).unwrap();
			let expected = table.iter().enumerate().find_map(|(i, &(code, len))| {
				(len > 0 && bits >> (16 - len) == u16::from(code)).then_some((Ok(i), usize::from(len)))
			});
			assert_eq!(
				(crate::api::vlc(r.rattle(), index), r.position()),
				expected.unwrap_or((Err(Error::Range), 0)),
				"{bits:016b}"
			);
		}
	}
}
