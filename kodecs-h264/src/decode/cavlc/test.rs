use super::*;

#[test]
fn every_vlc_lookahead_matches_linear_scan() {
	for table in (0..5)
		.map(coeff_token)
		.chain((1..16).map(total_zeros))
		.chain((1..4).map(total_zeros_dc))
		.chain((1..8).map(run_before))
	{
		for bits in 0..=u16::MAX {
			let data = bits.to_be_bytes();
			let mut r = BitReader::new(&data).unwrap();
			let expected = table.codes.iter().enumerate().find_map(|(i, &(code, len))| {
				(len > 0 && bits >> (16 - len) == u16::from(code)).then_some((Ok(i), usize::from(len)))
			});
			assert_eq!(
				(vlc(&mut r, table), r.position()),
				expected.unwrap_or((Err(Error::Range), 0)),
				"{bits:016b}"
			);
		}
	}
}
