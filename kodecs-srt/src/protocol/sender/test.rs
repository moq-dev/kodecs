use super::*;
use crate::fuzz::open_connection;

/// Cuts a message of `size` bytes into packets of at most 1024.
fn pieces(size: usize) -> Vec<api::Piece> {
	let mut media = api::Media::new(TimeBase::new(Instant::ZERO), 1024, SeqNumber(0));
	let (mut pieces, mut left) = (Vec::new(), size);
	while pieces.last().is_none_or(|piece: &api::Piece| !piece.last) {
		let piece = media.cut(0, left, pieces.is_empty());
		left -= piece.size;
		pieces.push(piece);
	}
	pieces
}

#[test]
fn empty_message() {
	assert_eq!(pieces(0).len(), 1);
}

#[test]
fn large_message() {
	let pieces = pieces(10240);
	assert_eq!(pieces.len(), 10);
	assert!(pieces.iter().all(|piece| piece.message == pieces[0].message));
	assert!(pieces.windows(2).all(|pair| pair[1].sequence == pair[0].sequence + 1));
}

/// Messages take consecutive packets, whose bytes are theirs.
#[test]
fn a_message_keeps_its_bytes() {
	let settings = open_connection(None, SeqNumber(SeqNumber::MAX - 1)).settings;
	let mut sender = Sender::new(&settings, None);
	let mut left: Bytes = (0..3000).map(|n| n as u8).collect::<Vec<_>>().into();
	let whole = left.clone();
	let (mut payload, mut first) = (Vec::new(), true);
	loop {
		let (packet, last) = sender.cut(Instant::ZERO, &mut left, first);
		first = false;
		payload.extend_from_slice(&packet.payload);
		if last {
			break;
		}
	}
	assert_eq!(payload, whole);
}

#[test]
fn a_gigabit_paces_the_sender() {
	let ms = |n: u64| u128::from(n) * 1_000_000;
	let mut input = api::input();

	// initialize statistics
	assert_eq!(api::count(&mut input, 0, 0, 0), None);

	for n in 1..100 {
		api::count(&mut input, ms(n), 2, 2_000);
	}
	assert_eq!(api::count(&mut input, ms(1001), 0, 0), Some(8_000));
}

/// The ceiling rounds down to whole microseconds, but never to none.
#[test]
fn a_period_is_at_least_a_microsecond() {
	for (size, us) in [(0, 1), (124, 1), (250, 2), (1316, 10)] {
		assert_eq!(api::paced(size), us * 1_000);
	}
	assert_eq!(
		api::paced(u64::MAX),
		u128::from(u64::MAX / 125_000_000) * 1_000,
		"saturated"
	);
}
