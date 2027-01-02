//! What the decoder refuses to hand the driver: pictures, sizes, and references a hostile or
//! damaged stream asks for. `just miri` runs them in a process of their own.

use super::Synthetic;

/// A test stream, by its path in the workspace.
fn data(path: &str) -> Vec<u8> {
	let root = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
	let path = root.join("..").join(path);
	std::fs::read(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"))
}

#[test]
fn caps_pictures_started_in_one_access_unit() {
	use crate::decode::{probe, Decoder};
	use crate::{
		mock::{Mock, State},
		Codec,
	};
	let stream = data("kodecs-h264/tests/data/bframes_64x64_pattern_30f.h264");
	let (display, mock) = Mock::open(State::default());
	probe(&display, Codec::H264, None).unwrap();
	let mut decoder = Decoder::from_display(display, Codec::H264).unwrap();
	let error = decoder
		.submit(&stream, 0)
		.expect_err("a second picture must be refused");
	assert_eq!(error.kind, crate::decode::DecodeErrorKind::Limit);
	assert_eq!(mock.state().syncs, 0);
	assert!(decoder.flush_frames().unwrap().is_empty());
}

#[test]
fn rejects_driver_picture_dimensions() {
	use crate::mock::{Mock, State};
	use crate::{Codec, VAProfile};
	let (display, _mock) = Mock::open(State {
		max_picture_width: Some(32),
		max_picture_height: Some(32),
		..State::default()
	});
	let format = crate::decode::Format {
		codec: Codec::H265,
		profile: VAProfile::VAProfileHEVCMain,
		coded: (64, 64),
		visible: (64, 64),
		max_dpb_frames: 1,
	};
	let error = crate::decode::Sequence::new(&display, format, std::num::NonZeroUsize::MIN)
		.err()
		.expect("driver dimensions must be enforced");
	assert!(error.to_string().contains("coded picture width"));
}

#[test]
fn h264_bounds_reject_promoted_level() {
	use crate::decode::Bounds;
	use kodecs_h264::Level;

	let bounds = Bounds {
		level: Some(Level::L4.value()),
		..Bounds::default()
	};
	assert!(bounds.check_h264((3840, 2160), Level::L4).is_ok());
	assert!(bounds.check_h264((3840, 2160), Level::L5_1).is_err());
}

#[test]
fn driver_resolution_rejection_preserves_the_status_as_a_limit() {
	use crate::decode::{DecodeError, DecodeErrorKind};
	let status = crate::VaError::status(crate::bindings::VA_STATUS_ERROR_RESOLUTION_NOT_SUPPORTED);
	let error = DecodeError::stream(status.into());
	assert_eq!(error.kind, DecodeErrorKind::Limit);
	assert!(crate::testing::causes(&error).any(|e| e.downcast_ref::<crate::VaError>() == Some(&status)));
}

#[test]
fn caps_h265_pictures_started_in_one_access_unit() {
	use crate::decode::{probe, Decoder};
	use crate::{
		mock::{Mock, State},
		Codec,
	};
	let stream = data("kodecs-h265/tests/data/main_64x64_bframes_10f.h265");
	let (display, mock) = Mock::open(State::default());
	probe(&display, Codec::H265, None).unwrap();
	let mut decoder = Decoder::from_display(display, Codec::H265).unwrap();
	let error = decoder
		.submit(&stream, 0)
		.expect_err("a second H.265 picture must be refused");
	assert_eq!(error.kind, crate::decode::DecodeErrorKind::Limit);
	let crate::decode::Inner::H265(inner) = &decoder.inner else {
		unreachable!()
	};
	assert!(inner.poc_tracker.is_first_picture_in_bitstream() && inner.poc_tracker.is_first_picture_after_eos());
	assert_eq!(mock.state().syncs, 0);
	assert!(decoder.flush_frames().unwrap().is_empty());
}

#[test]
fn h265_setup_failure_can_retry_without_stale_state() {
	use crate::decode::{probe, Decoder};
	use crate::{
		mock::{Mock, State},
		Codec,
	};
	let (sets, pictures) = h265_pictures();
	let stream = [sets, pictures[0].clone()].concat();
	let (display, mock) = Mock::open(State {
		fail_buffers: true,
		..State::default()
	});
	probe(&display, Codec::H265, None).unwrap();
	let mut decoder = Decoder::from_display(display, Codec::H265).unwrap();
	let error = decoder.submit(&stream, 0).unwrap_err();
	assert!(matches!(error.kind, crate::decode::DecodeErrorKind::Driver(_)));
	assert!(crate::testing::causes(&error).any(|cause| cause.is::<crate::VaError>()));
	mock.state().fail_buffers = false;
	decoder
		.decode(&stream, 1)
		.expect("decoder recovers after setup failure");
}

/// A decoder on the fake driver, and the fake.
fn mocked(codec: crate::Codec) -> (crate::decode::Decoder, std::sync::Arc<crate::mock::Mock>) {
	let (display, mock) = crate::mock::Mock::open(crate::mock::State::default());
	let mut decoder = crate::decode::Decoder::from_display(display, codec).unwrap();
	decoder.bounds_mut().depth = 3.try_into().unwrap();
	(decoder, mock)
}

/// Checks that `decoder` is closed for good, blames the driver on every call, and once dropped has
/// destroyed neither a surface nor a context.
pub(crate) fn poisoned(mut decoder: crate::decode::Decoder, mock: &crate::mock::Mock) {
	use crate::decode::{DecodeError, DecodeErrorKind};
	use crate::mock::Call;

	let blamed = |error: DecodeError| assert!(matches!(error.kind, DecodeErrorKind::Driver(_)), "{error:#}");
	let mut out = Vec::new();
	blamed(decoder.submit(&[0, 0, 1], 9).unwrap_err());
	decoder.flush();
	blamed(decoder.receive(&mut out).unwrap_err());
	blamed(decoder.try_receive(&mut out).unwrap_err());
	blamed(decoder.receive_exported().unwrap_err());
	drop(decoder);
	let destroyed = |call: &Call| matches!(call, Call::DestroySurface(_) | Call::DestroyContext(_));
	assert!(!mock.take_calls().iter().any(destroyed));
	assert!(!mock.state().terminated(), "poisoned handles suppress teardown");
}

/// Decodes `unit`, which must fail for `reason`, and checks its picture is never output.
fn refused(decoder: &mut crate::decode::Decoder, unit: &[u8], timestamp: u64, reason: &str) {
	let failed = decoder.submit(unit, timestamp).expect_err(reason);
	assert!(format!("{failed:#}").contains(reason), "{failed:#}");
	assert_eq!(failed.kind, crate::decode::DecodeErrorKind::MissingReference);
	while let Some(frame) = decoder.receive(&mut Vec::new()).unwrap() {
		assert_ne!(frame.timestamp, timestamp);
	}
}

/// The timestamps of the pictures left in `decoder`.
fn flushed(decoder: &mut crate::decode::Decoder) -> Vec<u64> {
	let frames = decoder.flush_frames().expect("the fake downloads");
	frames.iter().map(|frame| frame.timestamp).collect()
}

const LSB: kodecs_h264::PicOrderCnt = kodecs_h264::PicOrderCnt::Lsb { log2_max_lsb: 4 };

mod h264;

/// A stream joined at an inter picture has nothing to predict from until its next IDR picture.
#[test]
fn an_h264_inter_slice_on_an_empty_dpb_is_refused() {
	use kodecs_h264::SliceType::{B, P};

	let stream = Synthetic::new(64, false, LSB);
	for (slice_type, reason) in [
		(P, "P slice has no real reference"),
		(B, "B slice has no real reference"),
	] {
		let (mut decoder, _mock) = mocked(crate::Codec::H264);
		assert!(decoder.decode(&stream.parameter_sets(), 0).unwrap().is_empty());
		refused(&mut decoder, &stream.inter(slice_type, 1), 1, reason);

		let mut frames = decoder.decode(&stream.idr(), 2).expect("an IDR picture recovers");
		frames.extend(
			decoder
				.decode(&stream.inter(slice_type, 1), 3)
				.expect("it has a reference"),
		);
		let mut timestamps: Vec<_> = frames.iter().map(|frame| frame.timestamp).collect();
		timestamps.extend(flushed(&mut decoder));
		assert_eq!(timestamps, [2, 3]);
	}
}

/// A `frame_num` gap as long as the reference window leaves only invented pictures, which hold
/// nothing to predict from (8.2.5.2).
#[test]
fn an_h264_inter_slice_on_an_all_nonexisting_dpb_is_refused() {
	use kodecs_h264::SliceType::{B, P};

	for order in [LSB, kodecs_h264::PicOrderCnt::Decode] {
		let stream = Synthetic::new(64, true, order);
		for (slice_type, reason) in [
			(P, "P slice has no real reference"),
			(B, "B slice has no real reference"),
		] {
			let (mut decoder, _mock) = mocked(crate::Codec::H264);
			decoder.submit(&stream.idr(), 0).unwrap();
			refused(&mut decoder, &stream.inter(slice_type, 5), 1, reason);
			let crate::decode::Inner::H264(inner) = &decoder.inner else {
				unreachable!()
			};
			let references: Vec<_> = inner
				.dpb
				.frames()
				.filter(|frame| frame.mark == kodecs_h264::dpb::Mark::Short)
				.map(|frame| frame.handle.is_none())
				.collect();
			assert_eq!(references, [true, true], "the gap evicted the IDR picture");

			flushed(&mut decoder);
			decoder.submit(&stream.idr(), 2).expect("an IDR picture recovers");
			decoder
				.submit(&stream.inter(slice_type, 1), 3)
				.expect("it has a reference");
			assert_eq!(flushed(&mut decoder), [2, 3]);
		}
	}
}

/// A slice may activate more references than the DPB holds (8.2.4.2), but not name a missing one.
#[test]
fn an_h264_slice_names_only_references_the_dpb_holds() {
	use kodecs_h264::{Modification, SliceType};

	let stream = Synthetic::new(64, false, LSB);
	let (mut decoder, _mock) = mocked(crate::Codec::H264);
	decoder.submit(&stream.idr(), 0).unwrap();

	let mut header = stream.header(SliceType::P, 1);
	header.modification_l0 = Some(vec![Modification { idc: 0, value: 1 }]);
	refused(
		&mut decoder,
		&stream.unit(&header, 3),
		1,
		"missing or excess reference picture",
	);

	header.modification_l0 = None;
	header.num_ref_idx_l0_active = 3;
	let weights = &mut header.weights.as_mut().unwrap().l0;
	weights.resize(3, weights[0]);
	decoder
		.submit(&stream.unit(&header, 3), 2)
		.expect("a short list is valid while no macroblock uses its empty entries");
	assert_eq!(flushed(&mut decoder), [0, 2]);
}

/// No frame repeats the `frame_num` of the reference before it (7.4.3), so one that does follows
/// the loss of every number between.
#[test]
fn a_repeated_h264_frame_num_is_a_gap() {
	use kodecs_h264::SliceType::P;

	// Where gaps are not allowed the picture is refused, and the stream goes on past it.
	let stream = Synthetic::new(64, false, LSB);
	let (mut decoder, _mock) = mocked(crate::Codec::H264);
	let mut timestamps = Vec::new();
	let mut take = |frames: Vec<crate::decode::Frame>| timestamps.extend(frames.iter().map(|frame| frame.timestamp));
	take(decoder.decode(&stream.idr(), 0).unwrap());
	refused(&mut decoder, &stream.inter(P, 0), 1, "invalid frame_num 0");
	take(decoder.decode(&stream.inter(P, 1), 2).unwrap());
	refused(&mut decoder, &stream.inter(P, 1), 3, "invalid frame_num 1");
	take(decoder.decode(&stream.inter(P, 2), 4).unwrap());
	take(decoder.flush_frames().unwrap());
	assert_eq!(timestamps, [0, 2, 4]);

	// Where they are, the invented frames evict every real one.
	let stream = Synthetic::new(64, true, LSB);
	let (mut decoder, _mock) = mocked(crate::Codec::H264);
	decoder.submit(&stream.idr(), 0).unwrap();
	decoder.submit(&stream.inter(P, 1), 1).unwrap();
	refused(&mut decoder, &stream.inter(P, 1), 2, "P slice has no real reference");
}

/// `MaxLongTermFrameIdx + 1`, as the marking obeys it: how many indices a picture may take.
fn long_term_limit(decoder: &crate::decode::H264) -> u32 {
	use kodecs_h264::{Marking, Mmco};

	let allowed = |index: &u32| {
		let marking = Marking::Adaptive(vec![Mmco::CurrentToLong(*index)]);
		decoder.dpb.clone().mark(0, &marking).is_ok()
	};
	(0..17).take_while(allowed).count() as u32
}

/// A picture that changes the sequence without an IDR derives its order count from a fresh start,
/// not from the last pictures of the sequence before.
#[test]
fn an_sps_change_forgets_the_previous_order_count() {
	use kodecs_h264::{Marking, Mmco, PicOrderCnt, SliceType};

	// Order count type 0 carries over the last reference's count, type 2 the last picture's
	// frame_num.
	for order in [LSB, PicOrderCnt::Decode] {
		let (mut decoder, _mock) = mocked(crate::Codec::H264);
		let old = Synthetic::new(64, false, order.clone());
		decoder.submit(&old.idr(), 0).unwrap();
		decoder.submit(&old.inter(SliceType::P, 1), 1).unwrap();
		let crate::decode::Inner::H264(inner) = &mut decoder.inner else {
			unreachable!()
		};
		let limit = Marking::Adaptive(vec![Mmco::MaxLong(1)]);
		inner.dpb.mark(2, &limit).unwrap();

		let new = Synthetic::new(128, false, order);
		decoder
			.submit(&new.inter(SliceType::I, 0), 2)
			.expect("an I picture needs no reference");
		let crate::decode::Inner::H264(inner) = &decoder.inner else {
			unreachable!()
		};
		assert_eq!(long_term_limit(inner), u32::from(new.sps.max_num_ref_frames));
		let orders: Vec<_> = inner.dpb.frames().map(|frame| frame.poc).collect();
		assert_eq!(orders, [0], "only the new sequence is left, counted from zero");
		assert_eq!(flushed(&mut decoder), [0, 1, 2]);
	}
}

/// `main_64x64_bframes_10f.h265`: its parameter sets, then its pictures in decoding order.
fn h265_pictures() -> (Vec<u8>, Vec<Vec<u8>>) {
	let stream = data("kodecs-h265/tests/data/main_64x64_bframes_10f.h265");
	let starts: Vec<_> = (0..stream.len() - 3)
		.filter(|&at| stream[at..].starts_with(&[0, 0, 1]))
		.collect();
	let (mut sets, mut pictures) = (Vec::new(), Vec::new());
	for (index, &start) in starts.iter().enumerate() {
		let unit = &stream[start..starts.get(index + 1).copied().unwrap_or(stream.len())];
		match (unit[3] >> 1) & 0x3f {
			0..=31 => pictures.push(unit.to_vec()),
			// The stream repeats the same sets before its second random access point.
			32..=34 if pictures.is_empty() => sets.extend_from_slice(unit),
			_ => {}
		}
	}
	assert_eq!(pictures.len(), 10);
	(sets, pictures)
}

/// Level 8.5 bounds no picture size, so its sequences are refused before the driver allocates
/// anything for them.
#[test]
fn h265_level_8_5_is_refused_before_allocating() {
	let (sets, pictures) = h265_pictures();
	// Annex B hides no start code in the SPS, whose level is its 15th byte with emulation
	// prevention removed: the header, a byte of ids, and the 11 bytes of the general profile.
	let sps = (0..sets.len())
		.find(|&at| sets[at..].starts_with(&[0, 0, 1, 0x42]))
		.unwrap()
		+ 3;
	let mut zeros = 0;
	let mut payload = Vec::new();
	for (at, &byte) in sets.iter().enumerate().skip(sps) {
		if zeros == 2 && byte == 3 {
			zeros = 0;
			continue;
		}
		zeros = if byte == 0 { zeros + 1 } else { 0 };
		payload.push(at);
	}
	let mut unbounded = sets.clone();
	assert_eq!(unbounded[payload[14]], 30, "the stream is Level 1");
	unbounded[payload[14]] = 255;

	let (mut decoder, mock) = mocked(crate::Codec::H265);
	decoder
		.submit(&unbounded, 0)
		.expect("the parser takes Level 8.5 for remuxers");
	let error = decoder.submit(&pictures[0], 0).unwrap_err();
	assert_eq!(error.kind, crate::decode::DecodeErrorKind::Limit);
	assert!(format!("{error:#}").contains("Level 8.5"));
	assert_eq!(mock.state().peak_live_surfaces, 0);
	assert_eq!(mock.state().live_contexts(), 0);

	decoder.submit(&sets, 1).unwrap();
	decoder
		.submit(&pictures[0], 1)
		.expect("the same sequence at Level 1 decodes");
	assert_eq!(flushed(&mut decoder), [1]);
}

/// An H.265 slice must not activate a reference the DPB lacks, whether the DPB is empty, holds
/// only pictures its reference picture set does not name, or lacks just one that it does.
#[test]
fn an_h265_slice_with_a_missing_reference_is_refused() {
	let (sets, pictures) = h265_pictures();
	// In decoding order: the IDR picture, a P picture, and a B picture between the two.
	for held in [&[][..], &[0]] {
		let (mut decoder, _mock) = mocked(crate::Codec::H265);
		decoder.submit(&sets, 0).unwrap();
		for &index in held {
			decoder.submit(&pictures[index], index as u64).unwrap();
		}
		refused(&mut decoder, &pictures[2], 2, "names a missing H.265 reference picture");
		// A refused first picture leaves the next one to start the stream.
		let crate::decode::Inner::H265(inner) = &decoder.inner else {
			unreachable!()
		};
		assert_eq!(inner.poc_tracker.is_first_picture_in_bitstream(), held.is_empty());
		assert_eq!(inner.poc_tracker.is_first_picture_after_eos(), held.is_empty());
		flushed(&mut decoder);

		// The stream decodes whole from its next IDR picture.
		let mut timestamps = Vec::new();
		let picture_count = if cfg!(miri) { 4 } else { pictures.len() };
		for (index, picture) in pictures.iter().take(picture_count).enumerate() {
			let frames = decoder
				.decode(picture, 10 + index as u64)
				.unwrap_or_else(|e| panic!("picture {index}: {e:#}"));
			timestamps.extend(frames.iter().map(|frame| frame.timestamp));
		}
		timestamps.extend(flushed(&mut decoder));
		timestamps.sort_unstable();
		assert_eq!(timestamps, (10..10 + picture_count as u64).collect::<Vec<_>>());
	}
}

/// A driver that cannot say its picture limits has none to enforce.
#[test]
fn a_failed_limit_query_is_no_limit() {
	let (mut decoder, mock) = mocked(crate::Codec::H264);
	mock.state().fail_attributes = true;
	let stream = Synthetic::new(64, false, LSB);
	decoder.submit(&stream.idr(), 0).expect("the driver takes the picture");
	assert_eq!(flushed(&mut decoder), [0]);
}

/// A redundant copy of a picture that decoded is discarded, not taken for a repeated `frame_num`.
#[test]
fn a_redundant_h264_picture_is_skipped() {
	use kodecs_h264::SliceType::P;

	let mut stream = Synthetic::new(64, false, LSB);
	stream.pps.redundant_pic_cnt_present = true;
	let (mut decoder, _mock) = mocked(crate::Codec::H264);
	decoder.submit(&stream.idr(), 0).unwrap();
	let mut unit = stream.inter(P, 1);
	let mut copy = stream.header(P, 1);
	copy.redundant_pic_cnt = 1;
	unit.extend(stream.unit(&copy, 3));
	decoder.submit(&unit, 1).expect("the primary picture decodes");
	decoder
		.submit(&stream.inter(P, 2), 2)
		.expect("its successor follows it");
	assert_eq!(flushed(&mut decoder), [0, 1, 2]);
}

#[test]
fn configured_limits_precede_driver_allocations() {
	use crate::decode::{Bounds, DecodeErrorKind};
	let avc = Synthetic::new(64, false, LSB).idr();
	let (sets, pictures) = h265_pictures();
	let hevc = [sets, pictures[0].clone()].concat();
	for (codec, unit) in [(crate::Codec::H264, avc), (crate::Codec::H265, hevc)] {
		for (size, level) in [(Some((63, 64)), None), (Some((64, 63)), None), (None, Some(29))] {
			let (mut decoder, mock) = mocked(codec);
			*decoder.bounds_mut() = Bounds {
				size,
				level,
				..Bounds::default()
			};
			assert_eq!(decoder.submit(&unit, 0).unwrap_err().kind, DecodeErrorKind::Limit);
			assert_eq!(mock.state().live_contexts(), 0);
			assert_eq!(mock.state().peak_live_surfaces, 0);
		}
		let (mut decoder, _mock) = mocked(codec);
		*decoder.bounds_mut() = Bounds {
			size: Some((64, 64)),
			level: Some(30),
			..Bounds::default()
		};
		decoder.submit(&unit, 1).unwrap();
		assert_eq!(flushed(&mut decoder), [1]);
	}
}

/// Pictures that wait for output while the references they pin leave the DPB.
fn h264_pinning_units() -> Vec<Vec<u8>> {
	use kodecs_h264::{PicOrderCnt, SliceType::P};
	let mut stream = Synthetic::new(64, false, PicOrderCnt::Lsb { log2_max_lsb: 16 });
	stream.sps.max_num_ref_frames = 8;
	let mut units = vec![stream.idr()];
	let mut frame_num = 0u32;
	let mut poc = 2u32;
	for _ in 0..8 {
		frame_num += 1;
		let mut header = stream.header(P, frame_num % (1 << stream.sps.log2_max_frame_num));
		header.pic_order_cnt_lsb = poc;
		poc += 2;
		units.push(stream.unit(&header, 3));
	}
	for held in 0..2 {
		let mut header = stream.header(P, (frame_num + 1) % (1 << stream.sps.log2_max_frame_num));
		header.pic_order_cnt_lsb = 20_000 + 2 * held;
		header.marking = None;
		units.push(stream.unit(&header, 0));
		for _ in 0..8 {
			frame_num += 1;
			let mut header = stream.header(P, frame_num % (1 << stream.sps.log2_max_frame_num));
			header.pic_order_cnt_lsb = poc;
			poc += 2;
			units.push(stream.unit(&header, 3));
		}
	}
	units
}

fn h264_peak_live_surfaces(depth: usize) -> usize {
	let (mut decoder, mock) = mocked(crate::Codec::H264);
	decoder.bounds_mut().depth = depth.try_into().unwrap();
	let mut out = Vec::new();
	for (timestamp, unit) in h264_pinning_units().iter().enumerate() {
		decoder.submit(unit, timestamp as u64).unwrap();
		while decoder.receive(&mut out).unwrap().is_some() {}
	}
	let peak = mock.state().peak_live_surfaces;
	peak
}

/// Bounding the live surfaces syncs a picture nobody has asked for yet, whose failure must not
/// wait for the call after.
#[test]
fn leaks_ambiguous_retire_fails_the_submission() {
	let (mut decoder, mock) = mocked(crate::Codec::H264);
	decoder.bounds_mut().depth = 1.try_into().unwrap();
	for (timestamp, unit) in h264_pinning_units().iter().enumerate() {
		mock.state().busy = true;
		mock.take_calls();
		let syncs = mock.state().syncs;
		let submitted = decoder.submit(unit, timestamp as u64);
		mock.state().busy = false;
		if mock.state().syncs == syncs {
			submitted.unwrap();
			while decoder.receive(&mut Vec::new()).unwrap().is_some() {}
			continue;
		}
		assert_eq!(mock.state().syncs, syncs + 1, "nothing else syncs on a wedged driver");
		let error = submitted.unwrap_err();
		assert!(
			matches!(error.kind, crate::decode::DecodeErrorKind::Driver(_)),
			"{error:#}"
		);
		return poisoned(decoder, &mock);
	}
	panic!("the stream never pins more than the depth allows");
}

#[test]
fn h264_live_surfaces_stay_bounded() {
	for depth in [1, 3] {
		let peak = h264_peak_live_surfaces(depth);
		let expected = match depth {
			1 => 19,
			3 => 21,
			_ => unreachable!(),
		};
		assert_eq!(peak, expected, "depth={depth}");
	}
}

fn h265_peak_live_surfaces(depth: usize) -> usize {
	let (sets, pictures) = h265_pictures();
	let (mut decoder, mock) = mocked(crate::Codec::H265);
	decoder.bounds_mut().depth = depth.try_into().unwrap();
	decoder.submit(&sets, 0).unwrap();
	let mut out = Vec::new();
	let mut timestamp = 1;
	let repeats = if cfg!(miri) { 2 } else { 4 };
	for _ in 0..repeats {
		for picture in &pictures {
			while decoder.is_full() {
				decoder.receive(&mut out).unwrap().unwrap();
			}
			decoder.submit(picture, timestamp).unwrap();
			timestamp += 1;
		}
	}
	while decoder.receive(&mut out).unwrap().is_some() {}
	let peak = mock.state().peak_live_surfaces;
	peak
}

#[test]
fn h265_live_surfaces_stay_bounded() {
	for depth in [1, 3] {
		let peak = h265_peak_live_surfaces(depth);
		assert!(peak <= 16 + depth, "depth={depth} peak={peak}");
	}
}
