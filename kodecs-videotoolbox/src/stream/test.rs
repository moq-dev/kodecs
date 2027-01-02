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
	stream.submit(&annex_b(nals), timestamp)?;
	Ok(drain(stream))
}

fn drain(stream: &mut Stream<Scripted>) -> Vec<u64> {
	let mut out = Vec::new();
	while let Some(picture) = stream.receive().unwrap() {
		out.push(picture.timestamp);
	}
	out
}

fn finish(mut stream: Stream<Scripted>) -> Vec<u64> {
	stream.flush().unwrap();
	drain(&mut stream)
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
	struct NoMemory(Sink<Range, ()>);
	impl Session for NoMemory {
		type Picture = ();

		fn open(_: Codec, _: &ParameterSets, range: Range, depth: usize) -> Result<Self, Error> {
			Ok(Self(Sink::new(range, depth)?))
		}
		fn sink(&self) -> &Sink<Range, ()> {
			&self.0
		}
		fn wait(&mut self) -> Result<(), Error> {
			Ok(())
		}

		fn submit(&mut self, _: &[u8], _: u64, _: *mut c_void) -> Result<(), Error> {
			Err(Error::OutOfMemory)
		}
	}
	let mut stream = Stream::<NoMemory>::new(Codec::H265, false);
	stream.submit(&annex_b(&[VPS, HEVC_SPS, HEVC_PPS]), 1).unwrap();
	let before = stream.parameters.clone();
	let changed = &[0x44, 1, 0xc1];
	assert_eq!(stream.submit(&annex_b(&[changed, CRA]), 0), Err(Error::OutOfMemory));
	assert_eq!(stream.parameters, before);
	assert!(!stream.rasl.skip);
	assert!(stream.session.is_none());
}

#[test]
fn restart_while_earlier_pictures_are_still_in_flight() {
	let mut stream = Stream::<Scripted>::new(Codec::H265, false);
	let depth = NonZeroUsize::new(4).unwrap();
	stream.set_pipeline_depth(depth).unwrap();
	stream.submit(&annex_b(&[VPS, HEVC_SPS, HEVC_PPS, CRA]), 100).unwrap();
	assert_eq!(stream.set_pipeline_depth(depth), Err(Error::Active));
	stream.submit(&annex_b(&[DELTA]), 101).unwrap();
	stream.submit(&annex_b(&[CRA]), 50).unwrap();
	stream.submit(&annex_b(&[RASL]), 49).unwrap();
	stream.submit(&annex_b(&[DELTA]), 51).unwrap();
	assert_eq!(stream.submit(&annex_b(&[CRA]), 0), Err(Error::Full));
	assert_eq!(drain(&mut stream), [100, 101]);
	assert_eq!(finish(stream), [50, 51]);
}

#[test]
fn full_pipeline_survives_flush_and_reuse() {
	let mut stream = Stream::<Scripted>::new(Codec::H265, true);
	stream.set_pipeline_depth(NonZeroUsize::MIN).unwrap();
	stream.submit(&annex_b(&[VPS, HEVC_SPS, HEVC_PPS, CRA]), 10).unwrap();
	let delta = annex_b(&[DELTA]);
	assert_eq!(stream.submit(&delta, 11), Err(Error::Full));
	stream.flush().unwrap();
	assert_eq!(stream.submit(&delta, 11), Err(Error::Full));
	assert_eq!(drain(&mut stream), [10]);
	stream.submit(&delta, 11).unwrap();
	assert_eq!(finish(stream), [11]);
}

#[test]
fn backward_cra_after_flush_still_suppresses_leading_rasl() {
	let mut stream = holding();
	stream.flush().unwrap();
	assert_eq!(drain(&mut stream), [100, 101]);
	assert_eq!(decode(&mut stream, &[CRA], 50), Ok(vec![]));
	assert_eq!(decode(&mut stream, &[RASL], 49), Ok(vec![]));
	assert_eq!(finish(stream), [50]);
}

struct Faults {
	sink: Sink<Range, u64>,
	wait_error: bool,
}

const CALLBACK_ERROR: Error = Error::Platform("decode callback", -1);
const WAIT_ERROR: Error = Error::Platform("wait", -2);
const DAMAGED: &[u8] = &[2, 1, REFUSED];

impl Session for Faults {
	type Picture = u64;

	fn open(_: Codec, _: &ParameterSets, range: Range, depth: usize) -> Result<Self, Error> {
		Ok(Self {
			sink: Sink::new(range, depth)?,
			wait_error: false,
		})
	}
	fn sink(&self) -> &Sink<Range, u64> {
		&self.sink
	}

	fn submit(&mut self, sample: &[u8], time: u64, token: *mut c_void) -> Result<(), Error> {
		if sample.last() == Some(&REFUSED) {
			self.sink.fail(token, CALLBACK_ERROR);
		} else {
			self.sink.complete(token, Some(time), false);
		}
		Ok(())
	}

	fn wait(&mut self) -> Result<(), Error> {
		if self.wait_error { Err(WAIT_ERROR) } else { Ok(()) }
	}
}

fn opened(low_delay: bool) -> Stream<Faults> {
	let mut stream = Stream::<Faults>::new(Codec::H265, low_delay);
	stream.set_pipeline_depth(NonZeroUsize::new(5).unwrap()).unwrap();
	stream.submit(&annex_b(&[VPS, HEVC_SPS, HEVC_PPS, CRA]), 100).unwrap();
	stream
}

#[test]
fn failed_restart_separates_the_earlier_timeline() {
	let mut stream = opened(false);
	stream.submit(&annex_b(&[DELTA]), 101).unwrap();
	stream.submit(&annex_b(&[&[0x2a, 1, REFUSED]]), 0).unwrap();
	assert_eq!(stream.receive(), Err(CALLBACK_ERROR));
	stream.submit(&annex_b(&[CRA]), 1).unwrap();
	stream.submit(&annex_b(&[DELTA]), 3).unwrap();
	stream.submit(&annex_b(&[DELTA]), 2).unwrap();
	stream.flush().unwrap();
	for time in [100, 101, 1, 2, 3] {
		assert_eq!(stream.receive(), Ok(Some(time)));
	}
}

#[test]
fn only_random_access_recovers_from_a_failed_reference() {
	for flush in [false, true] {
		let mut stream = opened(true);
		stream.submit(&annex_b(&[DAMAGED]), 101).unwrap();
		stream.submit(&annex_b(&[DELTA]), 102).unwrap();
		stream.submit(&annex_b(&[CRA]), 104).unwrap();
		stream.submit(&annex_b(&[RASL]), 103).unwrap();
		if flush {
			assert_eq!(stream.flush(), Err(CALLBACK_ERROR));
		} else {
			assert_eq!(stream.receive(), Err(CALLBACK_ERROR));
		}
		stream.submit(&annex_b(&[DELTA]), 105).unwrap();
		for time in [100, 104, 105] {
			assert_eq!(stream.receive(), Ok(Some(time)));
		}
		assert_eq!(stream.receive(), Ok(None));
	}
}

#[test]
fn new_sequence_accepts_keyframe_despite_old_callback_failure() {
	let mut stream = opened(true);
	stream.submit(&annex_b(&[DAMAGED]), 101).unwrap();
	stream.submit(&annex_b(&[&[0x44, 1, 0xc1], CRA]), 102).unwrap();
	assert_eq!(stream.receive(), Err(CALLBACK_ERROR));
	stream.submit(&annex_b(&[DELTA]), 103).unwrap();
	for time in [100, 102, 103] {
		assert_eq!(stream.receive(), Ok(Some(time)));
	}
}

#[test]
fn failed_wait_preserves_completed_pictures() {
	let mut stream = opened(false);
	stream.session.as_mut().unwrap().0.wait_error = true;
	assert_eq!(stream.flush(), Err(WAIT_ERROR));
	assert_eq!(stream.receive(), Ok(Some(100)));
	assert!(stream.session.is_none());
}

#[test]
fn failed_leading_picture_cannot_break_a_recovered_cra() {
	let mut stream = opened(true);
	stream.submit(&annex_b(&[DAMAGED]), 101).unwrap();
	stream.submit(&annex_b(&[CRA]), 104).unwrap();
	stream.submit(&annex_b(&[&[0x10, 1, REFUSED]]), 103).unwrap();
	stream.submit(&annex_b(&[DELTA]), 105).unwrap();
	assert_eq!(stream.receive(), Err(CALLBACK_ERROR));
	stream.submit(&annex_b(&[DELTA]), 106).unwrap();
	for time in [100, 104, 105, 106] {
		assert_eq!(stream.receive(), Ok(Some(time)));
	}
	assert_eq!(stream.receive(), Ok(None));
}

#[test]
fn forward_cra_after_flush_needs_an_explicit_sequence_boundary_for_a_seek() {
	for seek in [false, true] {
		let mut stream = holding();
		stream.flush().unwrap();
		assert_eq!(drain(&mut stream), [100, 101]);
		if seek {
			stream.submit(&annex_b(&[&[0x48, 1]]), 0).unwrap();
		}
		stream.submit(&annex_b(&[CRA]), 500).unwrap();
		stream.submit(&annex_b(&[RASL]), 499).unwrap();
		assert_eq!(finish(stream), if seek { vec![500] } else { vec![499, 500] });
	}
}
