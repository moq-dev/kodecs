use super::*;

fn n(value: u32) -> NonZeroU32 {
	NonZeroU32::new(value).unwrap()
}

#[test]
fn packed_planes_must_match_exactly() {
	assert!(I420::packed(n(4), n(4), &[0; 16], &[0; 4], &[0; 4]).is_ok());
	assert!(I420::packed(n(4), n(4), &[0; 15], &[0; 4], &[0; 4]).is_err());
	assert!(I420::packed(n(4), n(4), &[0; 17], &[0; 4], &[0; 4]).is_err());
	assert!(I420::packed(n(3), n(4), &[0; 12], &[0; 4], &[0; 4]).is_err());
	assert!(I420::packed(n(u32::MAX - 1), n(u32::MAX - 1), &[], &[], &[]).is_err());
}

#[test]
fn the_last_row_needs_no_padding() {
	let (y, c) = ([0; 6 * 3 + 4], [0; 3 + 2]);
	let frame = I420 {
		y: &y,
		u: &c,
		v: &c,
		stride_y: 6,
		stride_u: 3,
		stride_v: 3,
	};
	assert!(frame.validate(4, 4).is_ok());
	assert!(I420 { y: &y[1..], ..frame }.validate(4, 4).is_err());
	assert!(I420 { v: &c[1..], ..frame }.validate(4, 4).is_err());
	assert!(I420 { stride_u: 1, ..frame }.validate(4, 4).is_err());
}
