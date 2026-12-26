use super::*;
use crate::decode::{Decoder as VaDecoder, Inner};
use crate::mock::{Mock, State};
use crate::VAEntrypoint;

const STREAM: &[u8] = include_bytes!("../../../../kodecs-h265/tests/data/main_64x64_bframes_10f.h265");

/// Pick NAL units in order, skipping intervening pictures and SEI.
fn unit(stream: &[u8], kinds: &[NaluType]) -> Vec<u8> {
	let mut nalus = nalus(stream).unwrap().map(Result::unwrap);
	let mut unit = Vec::new();
	for &kind in kinds {
		let nalu = nalus.find(|nalu| nalu.header.type_ == kind).unwrap();
		unit.extend_from_slice(&[0, 0, 1]);
		unit.extend_from_slice(nalu.as_ref());
	}
	unit
}

fn idr() -> Vec<u8> {
	unit(STREAM, &[NaluType::IdrNLp])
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
	decoder
		.submit(&unit(STREAM, &[NaluType::Sps, NaluType::Pps]), 0)
		.unwrap();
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

	assert_eq!(mock.state().syncs, 0);
	assert!(decoder.receive(&mut Vec::new()).unwrap().is_none());
	decoder.submit(&p(4), 4).unwrap();
	let frames = decoder.flush_frames().unwrap();
	assert_eq!(frames.iter().map(|f| f.timestamp).collect::<Vec<_>>(), [0, 2, 4]);
}

#[test]
fn rejected_sequence_change_restores_the_active_context_and_pending_output() {
	let (mut decoder, mock) = decoder();
	decoder.submit(&idr(), 0).unwrap();
	decoder.submit(&idr(), 1).unwrap(); // Timestamp 0 is already due, 1 still waits in the DPB.
	let sequence = h265(&decoder).sequence.clone().unwrap();

	// The 200x130 parameter sets and the first P slice, without its IDR.
	let other = include_bytes!("../../../../kodecs-h265/tests/data/main_200x130_wpp_slices_5f.h265");
	let change = unit(other, &[NaluType::Sps, NaluType::Pps, NaluType::TrailR]);
	let error = decoder.submit(&change, 99).unwrap_err();
	assert_eq!(error.kind, DecodeErrorKind::MissingReference);
	assert!(Rc::ptr_eq(h265(&decoder).sequence.as_ref().unwrap(), &sequence));
	assert_eq!(mock.state().live_contexts(), 1);
	assert_eq!(decoder.receive(&mut Vec::new()).unwrap().unwrap().timestamp, 0);
	assert!(decoder.receive(&mut Vec::new()).unwrap().is_none());
	decoder
		.submit(&unit(STREAM, &[NaluType::Sps, NaluType::Pps]), 0)
		.unwrap();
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
	for picture in [idr(), unit(STREAM, &[NaluType::Cra])] {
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
	let cra = unit(STREAM, &[NaluType::Cra]);
	refuse_picture(&mut decoder, &mock, &cra);
	let mut rasl = p(2);
	rasl[3] = NaluType::RaslR.value() << 1;
	decoder.submit(&rasl, 1).expect("skip RASL with missing references");
	decoder.submit(&cra, 2).unwrap();
	decoder.submit(&rasl, 3).expect("replacement CRA starts the stream");
	let frames = decoder.flush_frames().unwrap();
	assert_eq!(frames.len(), 1);
	assert_eq!(frames[0].timestamp, 2);
}

#[test]
fn damage_after_an_end_marker_cannot_roll_back_a_finished_picture() {
	for end in [NaluType::Eos, NaluType::Eob] {
		let (mut decoder, _mock) = decoder();
		decoder.submit(&idr(), 0).unwrap();
		let mut picture = p(2).to_vec();
		picture.extend_from_slice(&[0, 0, 1, end.value() << 1, 1, 0, 0, 1, 2, 1, 0x40]);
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
	for (kind, expected) in [(NaluType::RaslR, false), (NaluType::Cra, true)] {
		let bytes = [kind.value() << 1, 1];
		let slice = Slice {
			nalu: Nalu::new(&bytes, MAX_ACCESS_UNIT_BYTES).unwrap(),
			header: SliceHeader::default(),
		};
		let pic = PictureData::new_from_slice(&slice, false, true, None, 256).unwrap();
		assert_eq!(pic.no_rasl_output_flag, expected, "{kind:?}");
	}
}
