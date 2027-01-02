use super::*;

#[test]
fn only_pictures_waiting_for_display_keep_readbacks() {
	let frame = |timestamp| DecodedFrame {
		timestamp,
		width: 2,
		height: 2,
		data: Bytes::from(vec![0; 6]),
	};
	let mut frames = Readbacks::default();
	frames.store(Some(16), frame(1));
	frames.store(Some(3), frame(2));
	frames.store(None, frame(3));
	assert_eq!(frames.0.iter().flatten().count(), 2);
	assert!(frames.drain(&[], false).is_empty());
	let output = frames.drain(&[3], true);
	assert_eq!(output.len(), 1);
	assert_eq!(output[0].timestamp, 2);
	assert!(frames.0.iter().all(Option::is_none));

	frames.store(Some(5), frame(4));
	assert!(frames.drain(&[], true).is_empty());
	assert!(frames.0.iter().all(Option::is_none));
}
