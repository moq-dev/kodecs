use super::*;
use crate::Codec;

const WAIT: Duration = Duration::from_millis(10);

/// Waits as the backends do, for at most `looks` looks, on a codec that gives
/// `found` at each. Returns how many it took to be called stuck, or `None` if
/// it never was.
fn looks_until_stuck(looks: u32, found: impl Fn(u32) -> Drained) -> Option<u32> {
	let mut stall = Stall::new(STUCK);
	for look in 0..looks {
		if stall.stuck() {
			return Some(look);
		}
		stall.waited(WAIT, found(look));
	}
	None
}

/// The looks that add up to the whole limit.
fn limit() -> u32 {
	STUCK.div_duration_f64(WAIT) as u32
}

#[test]
fn a_silent_codec_is_stuck_after_the_limit() {
	assert_eq!(looks_until_stuck(100 * limit(), |_| Drained::Nothing), Some(limit()));
}

/// However long the whole wait gets, a codec that still answers is only slow.
#[test]
fn a_slow_codec_is_never_stuck() {
	let slowest = limit();
	let found = |look| match look % slowest {
		last if last == slowest - 1 => Drained::Output,
		_ => Drained::Nothing,
	};
	assert_eq!(looks_until_stuck(100 * slowest, found), None);
}

#[test]
fn a_codec_that_goes_silent_gets_the_whole_limit_from_its_last_answer() {
	let last = 5 * limit();
	let found = |look| {
		if look <= last {
			Drained::Output
		} else {
			Drained::Nothing
		}
	};
	assert_eq!(looks_until_stuck(100 * limit(), found), Some(last + 1 + limit()));
}

/// End of stream is an answer, but nothing can follow it.
#[test]
fn a_codec_past_its_end_is_stuck() {
	assert_eq!(looks_until_stuck(100 * limit(), |_| Drained::Ended), Some(limit()));
}

const IDR: &[u8] = &[0, 0, 0, 1, 0x65, 0x88, 0x84];

#[test]
fn a_cut_requests_only_one_sync_frame_while_its_picture_is_in_flight() {
	let mut key = Keyframe::Idle.request(true, 4).unwrap();
	key.observe(3, true);
	for sample in 5..9 {
		assert!(key.request(false, sample).is_none());
	}
	key.observe(4, true);
	assert!(matches!(key, Keyframe::Idle));
}

#[test]
fn a_missed_cut_retries_once_and_a_delayed_keyframe_still_counts() {
	let mut key = Keyframe::Idle.request(true, 4).unwrap();
	key.observe(4, false);
	assert!(key.request(false, 8).is_none());
	key.observe(5, false);
	key = key.request(false, 8).unwrap();
	assert!(key.request(false, 9).is_none());
	key.observe(6, true);
	assert!(matches!(key, Keyframe::Idle));
}

#[test]
fn a_new_cut_supersedes_an_outstanding_request() {
	let key = Keyframe::Idle.request(true, 4).unwrap();
	let mut key = key.request(true, 6).unwrap();
	key.observe(4, true);
	key.observe(6, false);
	assert!(key.request(false, 7).is_none());
	key.observe(7, false);
	assert!(key.request(false, 8).is_some());
	key.observe(8, true);
	assert!(key.request(false, 9).is_none());
}

/// Frames raw NAL units as Annex B.
fn units(headers: &[&[u8]]) -> Vec<u8> {
	headers
		.iter()
		.flat_map(|unit| [&[0, 0, 0, 1], *unit].concat())
		.collect()
}

fn output(state: &mut EncoderState, keyframe: bool, unit: &[u8]) -> Result<Vec<u8>, Error> {
	let frame = state.output(0, keyframe, Bytes::copy_from_slice(unit))?;
	Ok(frame.payload.to_vec())
}

// First IDRs and their parameter sets from the parser fixtures
// idr_64x64_blue_2f.h264 and main_64x64_weightp_8f.h265.
const H264_AUD: &[u8] = &[0x09, 0x10];
const H264_SPS: &[u8] = &[
	0x67, 0x42, 0xc0, 0x0a, 0xdc, 0x42, 0x6c, 0x04, 0x40, 0x00, 0x00, 0x03, 0x00, 0x40, 0x00, 0x00, 0x0f, 0x03, 0xc4,
	0x89, 0xe0,
];
const H264_PPS: &[u8] = &[0x68, 0xce, 0x0f, 0x2c, 0x80];
const H264_IDR: &[u8] = &[
	0x65, 0x88, 0x84, 0x04, 0xbc, 0x46, 0x28, 0x00, 0x0c, 0xc4, 0xc7, 0x00, 0x01, 0x7d, 0x68, 0xe0, 0x00, 0x22, 0x43,
	0x27, 0x27, 0x27, 0x5d, 0x75, 0xd7, 0x5d, 0x75, 0xd7, 0x5d, 0x75, 0xd7, 0x80,
];
const H265_AUD: &[u8] = &[0x46, 0x01, 0x10];
const H265_VPS: &[u8] = &[
	0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03,
	0x00, 0x1e, 0x95, 0x90, 0x09,
];
const H265_SPS: &[u8] = &[
	0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x1e, 0xa0,
	0x20, 0x81, 0x05, 0x96, 0x56, 0x49, 0x24, 0xca, 0xf0, 0x16, 0x80, 0x80, 0x00, 0x00, 0x03, 0x00, 0x80, 0x00, 0x00,
	0x0f, 0x04,
];
const H265_PPS: &[u8] = &[0x44, 0x01, 0xc1, 0x72, 0xb6, 0x22, 0x40];
const H265_IDR: &[u8] = &[
	0x28, 0x01, 0xaf, 0x08, 0x60, 0xf9, 0x29, 0xe3, 0xff, 0xec, 0xb5, 0x95, 0x8b, 0xa0,
];

#[test]
fn a_keyframe_without_parameter_sets_gets_them() {
	let mut state = EncoderState::new(Codec::H264);
	state.add_parameter_sets(&units(&[H264_SPS, H264_PPS])).unwrap();
	for _ in 0..2 {
		assert_eq!(
			output(&mut state, true, &units(&[H264_IDR])).unwrap(),
			units(&[H264_SPS, H264_PPS, H264_IDR])
		);
	}
	assert_eq!(
		output(&mut state, false, &units(&[H264_IDR])).unwrap(),
		units(&[H264_IDR])
	);
}

#[test]
fn a_keyframe_that_already_carries_them_is_left_alone() {
	let mut state = EncoderState::new(Codec::H265);
	state
		.add_parameter_sets(&units(&[H265_VPS, H265_SPS, H265_PPS]))
		.unwrap();
	let unit = units(&[H265_AUD, H265_VPS, H265_SPS, H265_PPS, H265_IDR]);
	assert_eq!(output(&mut state, true, &unit).unwrap(), unit);
}

#[test]
fn parameter_sets_follow_a_leading_delimiter() {
	let mut state = EncoderState::new(Codec::H264);
	state.add_parameter_sets(&units(&[H264_SPS, H264_PPS])).unwrap();
	assert_eq!(
		output(&mut state, true, &units(&[H264_AUD, H264_IDR])).unwrap(),
		units(&[H264_AUD, H264_SPS, H264_PPS, H264_IDR])
	);
	let mut state = EncoderState::new(Codec::H265);
	state
		.add_parameter_sets(&units(&[H265_VPS, H265_SPS, H265_PPS]))
		.unwrap();
	assert_eq!(
		output(&mut state, true, &units(&[H265_AUD, H265_IDR])).unwrap(),
		units(&[H265_AUD, H265_VPS, H265_SPS, H265_PPS, H265_IDR])
	);
}

#[test]
fn partial_h264_keyframes_start_a_fresh_parser() {
	use kodecs_h264::{Parser, Unit};

	for set in [H264_SPS, H264_PPS] {
		let mut state = EncoderState::new(Codec::H264);
		state.add_parameter_sets(&units(&[H264_SPS, H264_PPS])).unwrap();
		let frame = output(&mut state, true, &units(&[H264_AUD, set, H264_IDR])).unwrap();
		assert_eq!(frame, units(&[H264_AUD, H264_SPS, H264_PPS, H264_IDR]));

		let mut parser = Parser::new(frame.len());
		let mut rest = frame.as_slice();
		let mut next = || parser.next(&mut rest).unwrap();
		assert!(matches!(next(), Some(Unit::Other { .. })));
		assert!(matches!(next(), Some(Unit::Sps { .. })));
		assert!(matches!(next(), Some(Unit::Pps { .. })));
		assert!(matches!(next(), Some(Unit::Slice { .. })));
		assert!(next().is_none());
	}
}

#[test]
fn partial_h265_keyframes_start_a_fresh_parser() {
	use kodecs_h265::{Parser, Unit};

	let sets = [H265_VPS, H265_SPS, H265_PPS];
	for present in 1..7 {
		let mut state = EncoderState::new(Codec::H265);
		state.add_parameter_sets(&units(&sets)).unwrap();
		let mut unit = vec![H265_AUD];
		for (index, set) in sets.into_iter().enumerate() {
			if present & (1 << index) != 0 {
				unit.push(set);
			}
		}
		unit.push(H265_IDR);
		let frame = output(&mut state, true, &units(&unit)).unwrap();
		assert_eq!(frame, units(&[H265_AUD, H265_VPS, H265_SPS, H265_PPS, H265_IDR]));

		let mut parser = Parser::new(frame.len());
		let mut rest = frame.as_slice();
		let mut next = || parser.next(&mut rest).unwrap();
		assert!(matches!(next(), Some(Unit::Other { .. })));
		assert!(matches!(next(), Some(Unit::Vps { .. })));
		assert!(matches!(next(), Some(Unit::Sps { .. })));
		assert!(matches!(next(), Some(Unit::Pps { .. })));
		assert!(matches!(next(), Some(Unit::Slice { .. })));
		assert!(next().is_none());
	}
}

#[test]
fn repeated_sets_move_before_sei_without_reframing_other_units() {
	let mut state = EncoderState::new(Codec::H264);
	let sei = [0, 0, 1, 0x06, 0x80];
	let idr = [&[0, 0, 1], H264_IDR].concat();
	let frame = [
		units(&[H264_AUD, H264_PPS]),
		sei.to_vec(),
		units(&[H264_SPS, H264_PPS]),
		idr.clone(),
	]
	.concat();
	assert_eq!(
		output(&mut state, true, &frame).unwrap(),
		[units(&[H264_AUD, H264_SPS, H264_PPS]), sei.to_vec(), idr].concat()
	);
}

#[test]
fn in_band_sets_replace_stale_config_even_on_the_first_picture() {
	let mut state = EncoderState::new(Codec::H264);
	let stale = [0x67, 0x42, 0xc0, 0x1e];
	state.add_parameter_sets(&units(&[&stale, H264_PPS])).unwrap();
	let expected = units(&[H264_SPS, H264_PPS, H264_IDR]);
	assert_eq!(
		output(&mut state, true, &units(&[H264_SPS, H264_IDR])).unwrap(),
		expected
	);
	assert_eq!(output(&mut state, true, &units(&[H264_IDR])).unwrap(), expected);
}

#[test]
fn a_keyframe_cannot_append_leading_junk_to_the_cached_pps() {
	let mut state = EncoderState::new(Codec::H264);
	state.add_parameter_sets(&units(&[H264_SPS, H264_PPS])).unwrap();
	let malformed = [&[0x80][..], IDR].concat();
	assert!(matches!(output(&mut state, true, &malformed), Err(Error::Codec(_))));
}

#[test]
fn parameter_sets_spread_over_config_buffers_are_merged() {
	let mut state = EncoderState::new(Codec::H265);
	for set in [H265_VPS, H265_SPS, H265_PPS, H265_PPS] {
		state.add_parameter_sets(&units(&[set])).unwrap();
	}
	assert_eq!(
		output(&mut state, true, &units(&[H265_IDR])).unwrap(),
		units(&[H265_VPS, H265_SPS, H265_PPS, H265_IDR])
	);
}

#[test]
fn parameter_sets_after_a_picture_replace_those_before() {
	let mut state = EncoderState::new(Codec::H264);
	state.add_parameter_sets(&units(&[H264_SPS, H264_PPS])).unwrap();
	output(&mut state, true, &units(&[H264_IDR])).unwrap();
	let sps = [0x67, 0x42, 0xc0, 0x28];
	state.add_parameter_sets(&units(&[&sps])).unwrap();
	assert_eq!(
		output(&mut state, true, &units(&[H264_IDR])).unwrap(),
		units(&[&sps, H264_PPS, H264_IDR])
	);
}

/// Some devices only send them with the first keyframe.
#[test]
fn parameter_sets_in_a_keyframe_serve_later_ones() {
	let mut state = EncoderState::new(Codec::H264);
	let unit = units(&[H264_SPS, H264_PPS, H264_IDR]);
	assert_eq!(output(&mut state, true, &unit).unwrap(), unit);
	assert_eq!(output(&mut state, true, &units(&[H264_IDR])).unwrap(), unit);
}

#[test]
fn a_keyframe_no_decoder_could_start_at_is_refused() {
	let mut state = EncoderState::new(Codec::H265);
	state.add_parameter_sets(&units(&[H265_SPS, H265_PPS])).unwrap();
	assert!(output(&mut state, true, &units(&[H265_IDR])).is_err());
}

#[test]
fn output_is_paired_with_the_frame_it_was_encoded_from() {
	let mut state = EncoderState::new(Codec::H264);
	state.push_timestamp(0, 1_000);
	state.push_timestamp(33_333, 34_333);

	// The codec is a frame behind, so the first output carries the first
	// frame's sample time while the second frame is already in.
	let unit = Bytes::from_static(IDR);
	assert_eq!(state.output(0, false, unit.clone()).unwrap().timestamp, 1_000);
	assert_eq!(state.output(33_333, false, unit).unwrap().timestamp, 34_333);
}

#[test]
fn an_unmatched_sample_time_falls_back_to_the_oldest_frame() {
	let mut queue = TimestampQueue::default();
	queue.push(0, 1_000);
	assert_eq!(queue.take(12_345), 1_000);

	// Nothing outstanding: repeat rather than jump back to zero.
	assert_eq!(queue.take(12_345), 1_000);
}

#[test]
fn frames_the_codec_dropped_do_not_accumulate_or_return() {
	let mut queue = TimestampQueue::default();
	for sample in 0..1_000 {
		queue.push(sample, sample as u64);
		// Every other frame is dropped.
		if sample % 2 == 1 {
			assert_eq!(queue.take(sample), sample as u64);
			assert!(queue.len() <= TimestampQueue::REORDER);
		}
	}
	// An unknown time gets the next frame, not one dropped before.
	queue.push(1_000, 1_000);
	assert_eq!(queue.take(-1), 1_000);
	assert_eq!(queue.take(-1), 1_000);
}

#[test]
fn a_codec_that_gives_nothing_back_does_not_grow_the_queue() {
	let mut queue = TimestampQueue::default();
	let frames = 3 * TimestampQueue::LIMIT as i64;
	for sample in 0..frames {
		queue.push(sample, sample as u64);
		assert!(queue.len() <= TimestampQueue::LIMIT);
	}
	assert_eq!(queue.take(frames - 1), frames as u64 - 1);
}

/// A device may use B-frames although it is asked not to.
#[test]
fn reordered_output_keeps_its_timestamps() {
	let mut queue = TimestampQueue::default();
	for sample in 0..=TimestampQueue::REORDER as i64 {
		queue.push(sample, 100 + sample as u64);
	}
	for sample in (0..=TimestampQueue::REORDER as i64).rev() {
		assert_eq!(queue.take(sample), 100 + sample as u64);
	}
}

#[test]
fn decoder_preserves_slots_and_reports_the_last_picture() {
	use crate::api::{Phase, Receive, render};

	assert_eq!(render(false, false, false), Some(true));
	assert_eq!(render(false, false, true), None);
	assert_eq!(render(true, false, true), Some(false));
	assert_eq!(render(false, true, true), Some(false));

	let open = Phase::Open;
	assert!(open.open());
	assert_eq!(open.receive(false, false, false), Receive::Poll);
	assert_eq!(open.receive(false, true, true), Receive::Empty);
	let finishing = open.advance(true, false, false);
	assert!(!finishing.open());
	assert_eq!(finishing.receive(false, false, true), Receive::Wait);
	assert_eq!(finishing.receive(false, true, true), Receive::Full);
	assert_eq!(finishing.receive(false, true, false), Receive::Wait);
	assert_eq!(finishing.advance(false, false, true), finishing);
	for (acquired, expected) in [(true, Receive::Empty), (false, Receive::Lost)] {
		let end = finishing.advance(false, true, acquired);
		assert!(!end.open());
		assert_eq!(end.receive(true, true, true), Receive::Ready);
		assert_eq!(end.receive(false, false, false), expected);
	}
}

#[test]
fn refused_keyframes_retire_the_output_without_committing_staged_sets() {
	let mut state = EncoderState::new(Codec::H264);
	state.push_timestamp(12, 42);
	state.push_timestamp(13, 43);
	state.push_timestamp(14, 44);
	state.keyframe = Keyframe::Idle.request(true, 12).unwrap();
	assert!(state.output(12, true, units(&[H264_SPS, H264_IDR]).into()).is_err());
	assert!(matches!(state.keyframe, Keyframe::Idle));
	// If the rejected buffer had leaked its SPS, this PPS would suffice.
	state.add_parameter_sets(&units(&[H264_PPS])).unwrap();
	assert!(state.output(-1, true, units(&[H264_IDR]).into()).is_err());
	state.add_parameter_sets(&units(&[H264_SPS])).unwrap();
	// The device echoes an unknown time again. Both rejected outputs
	// have already been consumed, so this must pair with the third input.
	let frame = state.output(-1, true, units(&[H264_IDR]).into()).unwrap();
	assert_eq!(frame.timestamp, 44);
	assert_eq!(frame.payload, units(&[H264_SPS, H264_PPS, H264_IDR]));
}

#[test]
fn allocation_failure_is_reported_as_out_of_memory() {
	assert_eq!(framing(FramingError::Memory), Error::OutOfMemory);
}

/// The original VecDeque implementation as an oracle for arbitrary drops,
/// repeated timestamps, and misordered or unrecognizable device echoes.
#[test]
fn timestamp_pairing_matches_the_deque() {
	use std::collections::VecDeque;

	let mut queue = TimestampQueue::new();
	let mut pending = VecDeque::new();
	let mut newest = None;
	let mut last = 0;
	let mut seed = 1u32;
	for step in 0..if cfg!(miri) { 100 } else { 10_000 } {
		seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
		if seed & 7 < 5 {
			let timestamp = u64::from(seed % 31);
			if pending.len() == 256 {
				pending.pop_front();
			}
			pending.push_back((step, timestamp));
			queue.push(step, timestamp);
		} else {
			let sample = step - i64::from(seed >> 26);
			let index = pending
				.iter()
				.position(|&(time, _)| time == sample)
				.or_else(|| pending.iter().position(|&(time, _)| Some(time) > newest));
			if let Some((fed, timestamp)) = index.and_then(|i| pending.remove(i)) {
				newest = newest.max(Some(fed));
				let behind = pending.partition_point(|&(time, _)| Some(time) < newest);
				pending.drain(..behind.saturating_sub(16));
				last = timestamp;
			}
			assert_eq!(queue.take(sample), last);
		}
		assert_eq!(queue.len(), pending.len());
	}
}

#[test]
fn input_rechecks_after_one_output_wait_and_stops_on_error() {
	// The first drain polls, a format change wakes the second and an input
	// alone becomes available during the third. No extra poll can consume it.
	let mut script = [
		(Duration::ZERO, (Drained::Nothing, None)),
		(INPUT_RECHECK, (Drained::Output, None)),
		(INPUT_RECHECK, (Drained::Nothing, Some(7))),
	]
	.into_iter();
	let slot = wait_for_input(|timeout| {
		let (expected, reply) = script.next().unwrap();
		assert_eq!(timeout, expected);
		Ok(reply)
	});
	assert_eq!(slot, Ok(7));
	assert!(script.next().is_none());

	let full = wait_for_input::<()>(|timeout| {
		assert_eq!(timeout, Duration::ZERO);
		Err(Error::Full)
	});
	assert_eq!(full, Err(Error::Full));
}

#[test]
fn an_input_never_returned_gets_the_whole_silence_budget() {
	let mut waited = Duration::ZERO;
	let result = wait_for_input::<()>(|timeout| {
		waited += timeout;
		Ok((Drained::Nothing, None))
	});
	assert_eq!(result, Err(Error::Stuck(STUCK)));
	assert_eq!(waited, STUCK);
}
