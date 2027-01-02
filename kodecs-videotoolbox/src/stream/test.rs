use super::*;
use crate::fuzz::{AVC_SPS, DROPPED, HEVC_SPS, REFUSED, Scripted, UNOPENABLE, annex_b};

const AVC_PPS: &[u8] = &[0x68, 0xe0];
const VPS: &[u8] = &[0x40, 1, 1];
const HEVC_PPS: &[u8] = &[0x44, 1, 0xc0];
const CRA: &[u8] = &[0x2a, 1, 4];
const RASL: &[u8] = &[0x10, 1, 4];
const DELTA: &[u8] = &[2, 1, 4];

/// The timestamps a unit releases.
fn decode(stream: &mut Stream<Scripted>, nals: &[&[u8]], timestamp: u64) -> Result<Vec<u64>, Error> {
	let ready = stream.decode(&annex_b(nals), timestamp)?;
	Ok(ready.into_iter().map(|picture| picture.timestamp).collect())
}

fn finish(stream: Stream<Scripted>) -> Vec<u64> {
	stream.finish().into_iter().map(|picture| picture.timestamp).collect()
}

/// An HEVC stream holding pictures 100 and 101 within its reorder depth of two.
fn holding() -> Stream<Scripted> {
	let mut stream = Stream::new(Codec::H265, false);
	assert_eq!(decode(&mut stream, &[VPS, HEVC_SPS, HEVC_PPS, CRA], 100), Ok(vec![]));
	assert_eq!(decode(&mut stream, &[DELTA], 101), Ok(vec![]));
	stream
}

#[test]
fn errors_keep_decoded_pictures() {
	// Each failure is on a random access picture that would restart the timeline.
	let failures: [&[&[u8]]; 4] = [
		// The session refuses the picture.
		&[&[0x2a, 1, REFUSED]],
		// The unit is malformed.
		&[CRA, VPS],
		// The new SPS is unusable.
		&[VPS, &[0x42, 1, 1], HEVC_PPS, CRA],
		// The first set conflicts with the second.
		&[HEVC_PPS, &[0x44, 1, 0xc1], CRA],
	];
	for nals in failures {
		let mut stream = holding();
		assert!(decode(&mut stream, nals, 0).is_err());
		assert!(stream.session.is_none());
		// Nothing decodes until random access, and the old parameter sets still hold.
		assert!(decode(&mut stream, &[DELTA], 1).is_err());
		assert_eq!(decode(&mut stream, &[CRA], 0), Ok(vec![100, 101]));
		assert_eq!(finish(stream), [0]);

		let mut stream = holding();
		assert!(decode(&mut stream, nals, 0).is_err());
		assert_eq!(finish(stream), [100, 101]);
	}
}

#[test]
fn a_session_that_will_not_open_keeps_decoded_pictures() {
	let mut stream = Stream::<Scripted>::new(Codec::H264, false);
	let idr: &[u8] = &[0x65, 1];
	assert_eq!(decode(&mut stream, &[AVC_SPS, AVC_PPS, idr], 9), Ok(vec![9]));
	// This Baseline SPS reorders nothing, so hold a picture by hand.
	assert!(
		stream
			.order
			.push(10, crate::fuzz::Picture { id: 0, timestamp: 10 }, 1)
			.is_empty()
	);
	assert_eq!(
		decode(&mut stream, &[AVC_SPS, UNOPENABLE, idr], 0),
		Err(Error::Hardware)
	);
	assert_eq!(finish(stream), [10]);
}

#[test]
fn an_early_restart_separates_timelines_and_skips_leading_pictures() {
	let mut stream = holding();
	// No picture has been released, and this one is on a new timeline.
	assert_eq!(decode(&mut stream, &[CRA], 50), Ok(vec![100, 101]));
	assert_eq!(decode(&mut stream, &[RASL], 49), Ok(vec![]));
	assert_eq!(decode(&mut stream, &[DELTA], 51), Ok(vec![]));
	// On the same timeline, a leading picture still has its references.
	assert_eq!(decode(&mut stream, &[CRA], 54), Ok(vec![50]));
	assert_eq!(decode(&mut stream, &[RASL], 53), Ok(vec![51]));
	assert_eq!(finish(stream), [53, 54]);
}

#[test]
fn a_dropped_random_access_picture_still_restarts() {
	let mut stream = holding();
	assert_eq!(decode(&mut stream, &[&[0x2a, 1, DROPPED]], 0), Ok(vec![100, 101]));
	assert_eq!(decode(&mut stream, &[DELTA], 1), Ok(vec![]));
	assert_eq!(finish(stream), [1]);
}

#[test]
fn low_delay_holds_nothing() {
	let mut stream = Stream::<Scripted>::new(Codec::H265, true);
	assert_eq!(decode(&mut stream, &[VPS, HEVC_SPS, HEVC_PPS], 0), Ok(vec![]));
	assert_eq!(decode(&mut stream, &[CRA], 0), Ok(vec![0]));
	assert_eq!(decode(&mut stream, &[DELTA], 1), Ok(vec![1]));
}

#[test]
fn allocation_failure_after_replacement_restores_the_old_sequence() {
	struct NoMemory;
	impl Session for NoMemory {
		type Picture = ();

		fn open(_: Codec, _: &ParameterSets, _: Range) -> Result<Self, Error> {
			Ok(Self)
		}

		fn submit(&mut self, _: &[u8], _: u64) -> Result<Option<()>, Error> {
			Err(Error::OutOfMemory)
		}
	}
	let mut stream = Stream::<NoMemory>::new(Codec::H265, false);
	stream.decode(&annex_b(&[VPS, HEVC_SPS, HEVC_PPS]), 1).unwrap();
	let before = stream.parameters.clone();
	let changed = &[0x44, 1, 0xc1];
	assert_eq!(stream.decode(&annex_b(&[changed, CRA]), 0), Err(Error::OutOfMemory));
	assert_eq!(stream.parameters, before);
	assert!(!stream.rasl.skip);
	assert!(stream.session.is_none());
}
