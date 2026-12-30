use super::*;
use crate::syntax::{BitReader, Error};

/// `x` then `y` as `se(v)` (9.1.1), zero-padded to bytes.
fn se_pair(x: i32, y: i32) -> Vec<u8> {
	let mut bits = Vec::new();
	for v in [x, y] {
		let code = if v > 0 {
			2 * v.unsigned_abs() - 1
		} else {
			2 * v.unsigned_abs()
		} + 1;
		let len = 32 - code.leading_zeros();
		bits.extend((1..len).map(|_| false));
		bits.extend((0..len).rev().map(|i| (code >> i) & 1 == 1));
	}
	let mut bytes = vec![0u8; bits.len().div_ceil(8)];
	for (n, &bit) in bits.iter().enumerate() {
		bytes[n / 8] |= u8::from(bit) << (7 - n % 8);
	}
	bytes
}

/// An `mvd_lX` component reads within [-8192, 8191.75] luma samples and fails just past it
/// (7.4.5.1), on either axis.
#[test]
fn mvd_range() {
	let read = |x, y| crate::api::read_mvd(BitReader::new(&se_pair(x, y)).unwrap().rattle());
	assert_eq!(read(MVD_MIN, MVD_MAX), Ok([MVD_MIN, MVD_MAX]));
	assert_eq!(read(MVD_MAX, MVD_MIN), Ok([MVD_MAX, MVD_MIN]));
	assert_eq!(read(MVD_MIN - 1, 0), Err(Error::Range));
	assert_eq!(read(MVD_MAX + 1, 0), Err(Error::Range));
	assert_eq!(read(0, MVD_MIN - 1), Err(Error::Range));
	assert_eq!(read(0, MVD_MAX + 1), Err(Error::Range));
}
