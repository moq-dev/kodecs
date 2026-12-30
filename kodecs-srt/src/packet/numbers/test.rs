use super::*;

/// Full ACK numbers use 1..=u32::MAX; zero denotes a light ACK.
impl FullAckSeqNumber {
	pub(crate) const INITIAL: FullAckSeqNumber = FullAckSeqNumber(1);
}

impl Add<u32> for FullAckSeqNumber {
	type Output = Self;

	fn add(self, offset: u32) -> Self {
		Self(api::ack_add(self.0, offset))
	}
}

#[test]
fn max() {
	assert_eq!(SeqNumber::MAX, 1 << 31);
	assert_eq!(SeqNumber::MAX_DIFF, 1 << 30);
	assert_eq!(SeqNumber::new_truncate(SeqNumber::MAX), SeqNumber(0));
}

#[test]
fn mod_num_addition() {
	assert_eq!(SeqNumber(14), SeqNumber(5) + 9);
	assert_eq!(SeqNumber(SeqNumber::MAX - 1) + 4, SeqNumber(3));
}

#[test]
fn mod_num_subtraction() {
	assert_eq!(SeqNumber(SeqNumber::MAX - 10) - (SeqNumber::MAX - 50), SeqNumber(40));
	assert_eq!(SeqNumber(4) - 10, SeqNumber(SeqNumber::MAX - 6));
	assert_eq!(SeqNumber(5) - SeqNumber(1), 4);
	assert_eq!(SeqNumber(2) - SeqNumber(SeqNumber::MAX - 1), 3);
	assert_eq!(SeqNumber(5) - SeqNumber(5), 0);
}

/// An offset past the modulus wraps rather than underflowing.
#[test]
fn sub_wraps_large_offsets() {
	assert_eq!(SeqNumber(3) - SeqNumber::MAX, SeqNumber(3));
	assert_eq!(SeqNumber(3) - (SeqNumber::MAX + 5), SeqNumber(SeqNumber::MAX - 2));
	assert_eq!(SeqNumber(3) - u32::MAX, SeqNumber(4));
	assert_eq!(SeqNumber(3) + u32::MAX, SeqNumber(2));
}

#[test]
fn wrap_and_half_range_are_stable() {
	assert_eq!(SeqNumber::new_truncate(SeqNumber::MAX - 1) + 2, SeqNumber(1));
	assert_eq!(SeqNumber(0).cmp(&SeqNumber(SeqNumber::MAX / 2)), Ordering::Less);
	assert_eq!(SeqNumber(SeqNumber::MAX / 2).cmp(&SeqNumber(0)), Ordering::Less);
	assert_eq!(api::add((1 << 26) - 1, 2, true), 1);
}

#[test]
fn mod_num_cmp() {
	assert_eq!(SeqNumber(3), SeqNumber(3));
	assert!(SeqNumber(3) < SeqNumber(4));
	assert!(SeqNumber(13) > SeqNumber(5));

	assert_eq!(SeqNumber(812_827).cmp(&SeqNumber(812_827)), Ordering::Equal);
	assert_eq!(SeqNumber(812_827), SeqNumber(812_827));
}
