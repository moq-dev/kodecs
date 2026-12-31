use super::recovers;

#[test]
fn finds_recovery_points() {
	// recovery_frame_cnt 0, exact_match_flag 1, broken_link_flag 0, changing_slice_group_idc 0.
	assert!(recovers(&[6, 1, 0b1100_0100, 0x80]));
	// recovery_frame_cnt 1 and 2.
	assert!(!recovers(&[6, 1, 0b0101_0001, 0x80]));
	assert!(!recovers(&[6, 1, 0b0111_0001, 0x80]));
	// After another message, whose type and size each run past one byte.
	let mut rbsp = vec![0xff, 0x01, 0xff, 0x02];
	rbsp.extend([6; 257]);
	assert!(!recovers(&[&rbsp[..], &[0x80]].concat()));
	assert!(recovers(&[&rbsp[..], &[6, 1, 0xc4, 0x80]].concat()));
}

/// A message cut short says nothing.
#[test]
fn ignores_damage() {
	for rbsp in [
		&[][..],
		&[6],
		&[0xff, 0xff],
		&[6, 0xff],
		&[6, 0, 0x80],
		&[6, 2, 0xc4],
		&[1, 9, 6, 1, 0xc4, 0x80],
	] {
		assert!(!recovers(rbsp), "{rbsp:?}");
	}
}

#[cfg(target_pointer_width = "32")]
#[cfg_attr(miri, ignore = "it walks 16 MiB")]
#[test]
fn number_overflow_is_ignored() {
	let mut bytes = vec![0xff; usize::MAX / 255 + 1];
	bytes.extend([0, 0, 6, 1, 0xc4, 0x80]);
	assert!(!recovers(&bytes));
}
