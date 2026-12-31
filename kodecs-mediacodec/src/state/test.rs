use super::*;
use crate::{Codec, Timestamp};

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

fn timestamp(micros: u64) -> Timestamp {
	Timestamp::from_micros(micros)
}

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

/// Annex B units: each header, then a payload byte.
fn units(headers: &[&[u8]]) -> Vec<u8> {
	headers
		.iter()
		.flat_map(|unit| [&[0, 0, 0, 1], *unit].concat())
		.collect()
}

fn output(state: &mut EncoderState, keyframe: bool, unit: &[u8]) -> Result<Vec<u8>, Error> {
	let frame = state.output(0, keyframe, Bytes::copy_from_slice(unit))?;
	Ok(frame.data.to_vec())
}

const H264_AUD: &[u8] = &[0x09, 0x10];
const H264_SPS: &[u8] = &[0x67, 0x42, 0xc0, 0x1e];
const H264_PPS: &[u8] = &[0x68, 0xce];
const H264_IDR: &[u8] = &[0x65, 0x88];
const H265_AUD: &[u8] = &[0x46, 0x01, 0x10];
const H265_VPS: &[u8] = &[0x40, 0x01, 0x0c];
const H265_SPS: &[u8] = &[0x42, 0x01, 0x01];
const H265_PPS: &[u8] = &[0x44, 0x01, 0xc1];
const H265_IDR: &[u8] = &[0x26, 0x01, 0xaf];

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

/// An SPS or VPS alone does not make a keyframe decodable.
#[test]
fn a_keyframe_with_some_parameter_sets_gets_the_rest() {
	let mut state = EncoderState::new(Codec::H265);
	state
		.add_parameter_sets(&units(&[H265_VPS, H265_SPS, H265_PPS]))
		.unwrap();
	let unit = units(&[H265_SPS, H265_IDR]);
	assert_eq!(
		output(&mut state, true, &unit).unwrap(),
		[units(&[H265_VPS, H265_SPS, H265_PPS]), unit].concat()
	);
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
	state.push_timestamp(0, timestamp(1_000));
	state.push_timestamp(33_333, timestamp(34_333));

	// The codec is a frame behind, so the first output carries the first
	// frame's sample time while the second frame is already in.
	let unit = Bytes::from_static(IDR);
	assert_eq!(
		state.output(0, false, unit.clone()).unwrap().timestamp,
		timestamp(1_000)
	);
	assert_eq!(state.output(33_333, false, unit).unwrap().timestamp, timestamp(34_333));
}

#[test]
fn an_unmatched_sample_time_falls_back_to_the_oldest_frame() {
	let mut queue = TimestampQueue::default();
	queue.push(0, timestamp(1_000));
	assert_eq!(queue.take(12_345), timestamp(1_000));

	// Nothing outstanding: repeat rather than jump back to zero.
	assert_eq!(queue.take(12_345), timestamp(1_000));
}

#[test]
fn frames_the_codec_dropped_do_not_accumulate_or_return() {
	let mut queue = TimestampQueue::default();
	for sample in 0..1_000 {
		queue.push(sample, timestamp(sample as u64));
		// Every other frame is dropped.
		if sample % 2 == 1 {
			assert_eq!(queue.take(sample), timestamp(sample as u64));
			assert!(queue.pending.len() <= TimestampQueue::REORDER);
		}
	}
	// An unknown time gets the next frame, not one dropped before.
	queue.push(1_000, timestamp(1_000));
	assert_eq!(queue.take(-1), timestamp(1_000));
	assert_eq!(queue.take(-1), timestamp(1_000));
}

#[test]
fn a_codec_that_gives_nothing_back_does_not_grow_the_queue() {
	let mut queue = TimestampQueue::default();
	let frames = 3 * TimestampQueue::LIMIT as i64;
	for sample in 0..frames {
		queue.push(sample, timestamp(sample as u64));
		assert!(queue.pending.len() <= TimestampQueue::LIMIT);
	}
	assert_eq!(queue.take(frames - 1), timestamp(frames as u64 - 1));
}

/// A device may use B-frames although it is asked not to.
#[test]
fn reordered_output_keeps_its_timestamps() {
	let mut queue = TimestampQueue::default();
	for sample in 0..=TimestampQueue::REORDER as i64 {
		queue.push(sample, timestamp(100 + sample as u64));
	}
	for sample in (0..=TimestampQueue::REORDER as i64).rev() {
		assert_eq!(queue.take(sample), timestamp(100 + sample as u64));
	}
}
