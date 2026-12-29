use super::*;
use crate::decode::test::bounds::poisoned;
use crate::decode::DecodeErrorKind;
use crate::decode::{Decoder as VaDecoder, Inner};
use crate::mock::{Mock, State, SurfaceStatus};
use crate::VAEntrypoint;

pub(super) const STREAM: &[u8] =
	include_bytes!("../../../../rattle/kodecs_h265/tests/data/main_64x64_bframes_10f.h265");

/// Pick NAL units in order, skipping intervening pictures and SEI.
fn unit(stream: &[u8], kinds: &[u8]) -> Vec<u8> {
	let mut nalus = nalus(stream).unwrap().map(Result::unwrap);
	let mut unit = Vec::new();
	for &kind in kinds {
		let nalu = nalus.find(|nalu| nalu.kind() == kind).unwrap();
		unit.extend_from_slice(&[0, 0, 1]);
		unit.extend_from_slice(nalu.data());
	}
	unit
}

fn idr() -> Vec<u8> {
	unit(STREAM, &[20])
}

/// The stream's first P header with a single short-term reference at POC - 2.
/// Its eight POC bits follow first_slice_segment_in_pic_flag, PPS 0 and slice_type P.
fn p(poc: u8) -> [u8; 13] {
	let high = 0xd0 | (poc >> 5);
	let low = (poc << 3) | 1;
	[0, 0, 1, 2, 1, high, low, 0x57, 0x84, 0x46, 0x10, 0xc0, 0xb1]
}

fn decoder() -> (VaDecoder, Arc<Mock>) {
	let (display, mock) = Mock::open(State::default());
	let mut decoder = VaDecoder::from_display(display, Codec::H265).unwrap();
	decoder.bounds_mut().depth = 3.try_into().unwrap();
	decoder.submit(&unit(STREAM, &[33, 34]), 0).unwrap();
	(decoder, mock)
}

fn h265(decoder: &VaDecoder) -> &Decoder {
	let Inner::H265(inner) = &decoder.inner else {
		unreachable!()
	};
	inner
}

fn refuse_picture(decoder: &mut VaDecoder, mock: &Mock, picture: &[u8]) {
	mock.state().refuse_pictures.push(VAEntrypoint::VAEntrypointVLD);
	let error = decoder.submit(picture, 99).unwrap_err();
	mock.state().refuse_pictures.clear();
	assert!(matches!(error.kind, DecodeErrorKind::Driver(_)), "{error:#}");
	assert!(format!("{error:#}").contains("picture end"), "{error:#}");
}

#[test]
fn rejected_trailing_pictures_preserve_the_references_and_output_order() {
	let (mut decoder, mock) = decoder();
	decoder.submit(&idr(), 0).unwrap();
	decoder.submit(&p(2), 2).unwrap();
	// The bad RPS names only POC 99. The other two failures come after
	// successfully decoding a first slice whose RPS drops POC 2.
	let error = decoder.submit(&p(101), 99).unwrap_err();
	assert_eq!(error.kind, DecodeErrorKind::MissingReference);
	let truncated = [&p(2)[..], &[0, 0, 1, 2, 1, 0x40]].concat();
	let error = decoder.submit(&truncated, 99).unwrap_err();
	assert_eq!(error.kind, DecodeErrorKind::Malformed);
	refuse_picture(&mut decoder, &mock, &p(2));

	assert_eq!(mock.state().syncs, 3, "both references, then the picture that failed");
	assert!(decoder.receive(&mut Vec::new()).unwrap().is_none());
	decoder.submit(&p(4), 4).unwrap();
	let frames = decoder.flush_frames().unwrap();
	assert_eq!(frames.iter().map(|f| f.timestamp).collect::<Vec<_>>(), [0, 2, 4]);
}

#[test]
fn dependent_segments_require_the_same_sequence() {
	let stream = include_bytes!("../../../../rattle/kodecs_h265/tests/data/main_200x130_wpp_slices_5f.h265");
	let mut pps = unit(stream, &[34]);
	pps[5] |= 0x20; // dependent_slice_segments_enabled_flag after two zero ids.
	let mut sps = unit(stream, &[33]);
	let idr = unit(stream, &[20]);
	// IDR, not first, PPS 0, dependent, CTB address 1 (six bits for 35 CTBs),
	// zero entry points, byte alignment and slice data.
	let dependent = [0, 0, 1, 0x28, 1, 0x30, 0x70, 0xc0];
	let (mut decoder, _mock) = decoder();
	decoder.submit(&sps, 0).unwrap();
	decoder.submit(&pps, 0).unwrap();
	decoder.submit(&[&idr[..], &dependent].concat(), 1).unwrap();

	// Change only general_level_idc. The reinterpreted PPS is still identical.
	assert_eq!(sps[20], 60);
	sps[20] = 90;
	let error = decoder.submit(&[&idr[..], &sps, &dependent].concat(), 2).unwrap_err();
	assert_eq!(error.kind, DecodeErrorKind::Malformed);
	assert!(format!("{error:#}").contains("dependent slice segment changes parameter sets"));
}

/// The stream's PPS with `output_flag_present_flag` set, the bit after its two zero ids and
/// `dependent_slice_segments_enabled_flag`.
fn pps_with_output_flag() -> Vec<u8> {
	let mut pps = unit(STREAM, &[34]);
	assert_eq!(pps[5] & 0xd0, 0xc0, "ids of 0 and a clear output_flag_present_flag");
	pps[5] |= 0x10;
	pps
}

/// [`p`] with `pic_output_flag`, which follows slice_type, sent as `output`.
fn p_with_output_flag(poc: u8, output: bool) -> Vec<u8> {
	let p = p(poc);
	let mut picture = p[..5].to_vec();
	let mut carry = (p[5] & 0xf8) | u8::from(output) << 2;
	let mut rest = p[5] & 0x07;
	for &byte in &p[6..] {
		picture.push(carry | rest >> 1);
		carry = rest << 7;
		rest = byte;
	}
	picture.extend([carry | rest >> 1, rest << 7]);
	picture
}

/// A reference that is never output leaves the DPB without passing through the ready queue, so
/// only the rollback still holds it. The mock refuses a reference pending on another context.
#[test]
fn a_rebuild_syncs_the_evicted_reference_it_rolls_back() {
	let (mut decoder, mock) = decoder();
	decoder.submit(&idr(), 0).unwrap();
	decoder.submit(&pps_with_output_flag(), 0).unwrap();
	decoder.submit(&p_with_output_flag(2, false), 2).unwrap();
	// Another POC 2 names only the IDR, which evicts the hidden one before the submission fails.
	refuse_picture(&mut decoder, &mock, &p_with_output_flag(2, false));
	assert_eq!(
		h265(&decoder).dpb.entries().len(),
		2,
		"the rollback restores the hidden reference"
	);

	decoder
		.submit(&p_with_output_flag(4, true), 4)
		.expect("the rebuilt context predicts from it");
	let frames = decoder.flush_frames().unwrap();
	assert_eq!(frames.iter().map(|f| f.timestamp).collect::<Vec<_>>(), [0, 4]);
}

/// Everything is idle once the old context can go, so a rebuild that fails closes the session
/// without the leak an ambiguous sync needs.
#[test]
fn a_failed_rebuild_closes_the_session_without_leaking() {
	for picture in [p(2).to_vec(), idr()] {
		let (mut decoder, mock) = decoder();
		decoder.submit(&idr(), 0).unwrap();
		mock.state().fail_contexts = true;
		mock.state().refuse_pictures = vec![VAEntrypoint::VAEntrypointVLD];
		let error = decoder.submit(&picture, 1).unwrap_err();
		assert!(matches!(error.kind, DecodeErrorKind::Driver(_)), "{error:#}");
		assert_eq!(mock.state().live_contexts(), 0);
		mock.state().refuse_pictures.clear();
		mock.state().fail_contexts = false;
		let error = decoder.submit(&idr(), 2).expect_err("the session is closed");
		assert!(format!("{error:#}").contains("poisoned"), "{error:#}");
		drop(decoder);
		assert!(mock.state().terminated(), "the display outlived the decoder");
	}
}

/// The context leaks with the failed picture still begun on its target, so the target may be
/// neither destroyed nor handed out again.
#[test]
fn leaks_ambiguous_rebuild_sync_retains_the_failed_target() {
	for picture in [p(2).to_vec(), idr()] {
		let (mut decoder, mock) = decoder();
		decoder.submit(&idr(), 0).unwrap();
		let earlier = h265(&decoder).dpb.entries()[0].handle.surface.id();
		mock.take_calls();
		{
			let mut state = mock.state();
			state.surface_status.insert(earlier, SurfaceStatus::Busy);
			state.refuse_renders = vec![VAEntrypoint::VAEntrypointVLD];
		}
		let error = decoder.submit(&picture, 1).unwrap_err();
		assert!(matches!(error.kind, DecodeErrorKind::Driver(_)), "{error:#}");
		assert_eq!(mock.state().live_surfaces(), 2);
		let pool = &decoder.sequence().unwrap().pool;
		assert!(pool.free.surfaces.lock().unwrap().is_empty());
		poisoned(decoder, &mock);
	}
}

/// The failed picture itself may be what wedged, with everything before it idle.
#[test]
fn leaks_ambiguous_failed_target_keeps_the_context() {
	for picture in [p(2).to_vec(), idr()] {
		let (mut decoder, mock) = decoder();
		decoder.submit(&idr(), 0).unwrap();
		h265(&decoder).dpb.entries()[0].handle.sync().unwrap();
		{
			let mut state = mock.state();
			state.busy = true;
			state.refuse_pictures = vec![VAEntrypoint::VAEntrypointVLD];
		}
		mock.take_calls();
		decoder.submit(&picture, 1).unwrap_err();
		poisoned(decoder, &mock);
	}
}

/// no_output_of_prior_pics_flag drops pictures nobody ever syncs, so only the drop finds out.
#[test]
fn leaks_ambiguous_discard_fails_the_idr() {
	let (mut decoder, mock) = decoder();
	decoder.submit(&idr(), 0).unwrap();
	mock.state().busy = true;
	mock.take_calls();
	let mut discard = idr();
	assert_eq!(discard[5] & 0xc0, 0x80, "a first slice that keeps the prior pictures");
	discard[5] |= 0x40;
	let error = decoder.submit(&discard, 1).unwrap_err();
	assert!(matches!(error.kind, DecodeErrorKind::Driver(_)), "{error:#}");
	assert_eq!(mock.state().syncs, 1, "the new picture never reached the wedged driver");
	poisoned(decoder, &mock);
}

/// A hidden reference leaves in the flush itself, which returns nothing to fail with.
#[test]
fn leaks_ambiguous_flush_poisons_what_follows() {
	for call_again in [false, true] {
		let (mut decoder, mock) = decoder();
		decoder.submit(&idr(), 0).unwrap();
		decoder.submit(&pps_with_output_flag(), 0).unwrap();
		decoder.submit(&p_with_output_flag(2, false), 2).unwrap();
		let hidden = h265(&decoder).dpb.entries().last().unwrap().handle.surface.id();
		mock.state().surface_status.insert(hidden, SurfaceStatus::Busy);
		mock.take_calls();
		decoder.flush();
		if call_again {
			poisoned(decoder, &mock);
		} else {
			drop(decoder);
			assert_eq!(mock.state().live_surfaces(), 2);
			assert_eq!(mock.state().live_contexts(), 1);
		}
	}
}

#[test]
fn rejected_sequence_change_restores_the_active_context_and_pending_output() {
	let (mut decoder, mock) = decoder();
	decoder.submit(&idr(), 0).unwrap();
	decoder.submit(&idr(), 1).unwrap(); // Timestamp 0 is already due, 1 still waits in the DPB.
	let sequence = h265(&decoder).sequence.clone().unwrap();

	// The 200x130 parameter sets and the first P slice, without its IDR.
	let other = include_bytes!("../../../../rattle/kodecs_h265/tests/data/main_200x130_wpp_slices_5f.h265");
	let change = unit(other, &[33, 34, 1]);
	let error = decoder.submit(&change, 99).unwrap_err();
	assert_eq!(error.kind, DecodeErrorKind::MissingReference);
	assert!(Rc::ptr_eq(h265(&decoder).sequence.as_ref().unwrap(), &sequence));
	assert_eq!(mock.state().live_contexts(), 1);
	assert_eq!(decoder.receive(&mut Vec::new()).unwrap().unwrap().timestamp, 0);
	assert!(decoder.receive(&mut Vec::new()).unwrap().is_none());
	decoder.submit(&unit(STREAM, &[33, 34]), 0).unwrap();
	decoder.submit(&p(2), 2).unwrap();
}

#[test]
fn failed_idr_setup_keeps_the_old_references() {
	let (mut decoder, mock) = decoder();
	decoder.submit(&idr(), 0).unwrap();
	mock.state().fail_buffers = true;
	let error = decoder.submit(&idr(), 1).unwrap_err();
	assert!(matches!(error.kind, DecodeErrorKind::Driver(_)));
	mock.state().fail_buffers = false;
	assert!(decoder.receive(&mut Vec::new()).unwrap().is_none());
	decoder.submit(&p(2), 2).unwrap();
}

#[test]
fn rejected_random_access_drains_old_output_but_never_reuses_old_references() {
	for picture in [idr(), unit(STREAM, &[21])] {
		let (mut decoder, mock) = decoder();
		decoder.submit(&idr(), 0).unwrap();
		refuse_picture(&mut decoder, &mock, &picture);
		assert!(h265(&decoder).dpb.entries().is_empty());
		assert_eq!(decoder.receive(&mut Vec::new()).unwrap().unwrap().timestamp, 0);
		let error = decoder.submit(&p(2), 2).unwrap_err();
		assert_eq!(error.kind, DecodeErrorKind::MissingReference);
		assert!(decoder.flush_frames().unwrap().is_empty());
	}
}

#[test]
fn failed_first_cra_still_skips_rasl_and_allows_a_replacement_cra() {
	let (mut decoder, mock) = decoder();
	let cra = unit(STREAM, &[21]);
	refuse_picture(&mut decoder, &mock, &cra);
	let mut rasl = p(2);
	rasl[3] = 9 << 1;
	decoder.submit(&rasl, 1).expect("skip RASL with missing references");
	decoder.submit(&cra, 2).unwrap();
	decoder.submit(&rasl, 3).expect("replacement CRA starts the stream");
	let frames = decoder.flush_frames().unwrap();
	assert_eq!(frames.len(), 1);
	assert_eq!(frames[0].timestamp, 2);
}

/// The RASL pictures of a CRA picture that failed mid-stream lead back across it, and what follows
/// may not count from the order counts before it.
#[test]
fn failed_mid_stream_cra_skips_its_rasl_pictures() {
	let (mut decoder, mock) = decoder();
	decoder.submit(&idr(), 0).unwrap();
	decoder.submit(&p(2), 2).unwrap();
	refuse_picture(&mut decoder, &mock, &unit(STREAM, &[21]));
	let mut rasl = p(4);
	rasl[3] = 9 << 1;
	decoder.submit(&rasl, 4).expect("skip RASL with missing references");
	// Those of the next CRA picture lead back across the failure as well.
	decoder.submit(&unit(STREAM, &[21]), 5).unwrap();
	decoder.submit(&rasl, 6).expect("the next CRA starts the stream over");
	let frames = decoder.flush_frames().unwrap();
	assert_eq!(frames.iter().map(|f| f.timestamp).collect::<Vec<_>>(), [0, 2, 5]);
}

/// A RASL picture nobody decodes must not rebuild the sequence for the parameter sets it names.
#[test]
fn a_skipped_rasl_picture_keeps_the_active_sequence() {
	let (mut decoder, mock) = decoder();
	decoder.submit(&unit(STREAM, &[21]), 0).unwrap();
	let sequence = h265(&decoder).sequence.clone().unwrap();
	let other = include_bytes!("../../../../rattle/kodecs_h265/tests/data/main_200x130_wpp_slices_5f.h265");
	let mut rasl = unit(other, &[1]);
	rasl[3] = 9 << 1;
	let change = [unit(other, &[33, 34]), rasl].concat();
	mock.take_calls();
	decoder.submit(&change, 1).expect("skip RASL with missing references");
	assert!(Rc::ptr_eq(h265(&decoder).sequence.as_ref().unwrap(), &sequence));
	assert_eq!(mock.take_calls(), []);
	assert!(
		decoder.receive(&mut Vec::new()).unwrap().is_none(),
		"nothing came due early"
	);
}

#[test]
fn damage_after_an_end_marker_cannot_roll_back_a_finished_picture() {
	for end in [36, 37] {
		let (mut decoder, _mock) = decoder();
		decoder.submit(&idr(), 0).unwrap();
		let mut picture = p(2).to_vec();
		picture.extend_from_slice(&[0, 0, 1, end << 1, 1, 0, 0, 1, 2, 1, 0x40]);
		assert_eq!(
			decoder.submit(&picture, 2).unwrap_err().kind,
			DecodeErrorKind::Malformed
		);
		for timestamp in [0, 2] {
			assert_eq!(decoder.receive(&mut Vec::new()).unwrap().unwrap().timestamp, timestamp);
		}
		assert!(h265(&decoder).dpb.entries().is_empty());
	}
}

#[test]
fn only_a_cra_gets_no_rasl_output_from_eos() {
	let mut parser = Parser::new(MAX_ACCESS_UNIT_BYTES);
	let header = nalus(STREAM)
		.unwrap()
		.flatten()
		.find_map(|nalu| match nalu.kind() {
			33 => {
				parser.parse_sps(&nalu).unwrap();
				None
			}
			34 => {
				parser.parse_pps(&nalu).unwrap();
				None
			}
			1 => Some(parser.parse_slice(&nalu).unwrap()),
			_ => None,
		})
		.unwrap();
	let mut tracker = kodecs_h265::PocTracker::seeded(false, false, Some((0, 0)));
	tracker.end_of_sequence();
	for (kind, expected) in [(9, false), (21, true)] {
		let bytes = [kind << 1, 1];
		let nalu = Nalu::new(&bytes, MAX_ACCESS_UNIT_BYTES).unwrap();
		let (poc, _) = tracker.derive(&nalu, &header, 4).unwrap();
		assert_eq!(poc.no_rasl_output_flag, expected, "{kind}");
	}
}
