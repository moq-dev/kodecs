use super::*;
use crate::amf0::allocation::{fail_after, fail_next};
use crate::drive::flush;
use crate::messages::MessagePayload;
use crate::{Error, Limit};

#[test]
fn handshake_input_is_bounded() {
	let mut io = Io::server([0; 32]);
	let input = vec![0; MAX_INPUT_BYTES + 1];
	assert!(matches!(io.read(&input), Err(Error::Limit(Limit::UndecodedInput))));
	assert!(io.wants_read());
}

/// Compare every restart position against the contiguous encoder. A view can
/// be dropped before writing and the next one can have a different capacity.
#[test]
fn short_writes_resume_inside_each_header_payload_and_reply() {
	use crate::chunk_io::ChunkSerializer;

	let mut io = Io::greeted();
	let mut reference = ChunkSerializer::new();
	let mut wire = Vec::new();
	let mut reply_end = 0;
	for (i, (size, timestamp)) in [
		(257, 0x100_0000),
		(257, 0x200_0000),
		(257, 0x300_0000),
		(0, 1),
		(128, 2),
	]
	.into_iter()
	.enumerate()
	{
		if i == 2 {
			let reply = vec![0x81, 0x82, 0x83];
			wire.extend_from_slice(&reply);
			io.queue_reply(reply).unwrap();
			reply_end = wire.len();
		}
		let payload = MessagePayload {
			type_id: 9,
			timestamp: RtmpTimestamp::new(timestamp),
			message_stream_id: 1,
			data: (0..size).map(|i| i as u8).collect::<Vec<_>>().into(),
		};
		wire.extend(reference.serialize(&payload, false).unwrap());
		io.send(api::Frame::Video, payload.data, payload.timestamp, Some(1))
			.unwrap();
	}
	assert_eq!(io.outgoing_slices(&mut []), 0);
	for offset in 0..wire.len() {
		io.assert_bounded();
		assert_eq!(io.wants_read(), offset >= reply_end);
		assert_eq!(io.outgoing_len(), wire.len() - offset);
		let mut head = [IoSlice::new(&[])];
		assert_eq!(io.outgoing_slices(&mut head), 1);
		assert!(!head[0].is_empty());
		assert!(wire[offset..].starts_with(&head[0]));
		io.sent(0);
		let mut slices = [IoSlice::new(&[]); 32];
		let n = io.outgoing_slices(&mut slices);
		let mut rest = &wire[offset..];
		for slice in &slices[..n] {
			assert!(!slice.is_empty());
			rest = rest.strip_prefix(&**slice).expect("the same bytes in wire order");
		}
		assert!(rest.is_empty());
		io.sent(1);
	}
	assert_eq!(io.outgoing_len(), 0);
	assert_eq!(io.outgoing_slices(&mut [IoSlice::new(&[])]), 0);
	assert!(io.wants_read());
}

#[test]
fn one_write_can_end_past_a_reply_in_later_media() {
	let mut io = Io::greeted();
	let message = |io: &mut Io| {
		io.send(
			api::Frame::Audio,
			Bytes::from_static(b"audio"),
			RtmpTimestamp::new(0),
			Some(0),
		)
	};
	message(&mut io).unwrap();
	io.sent(1);
	io.queue_reply(vec![0; 5]).unwrap();
	message(&mut io).unwrap();
	io.queue_reply(Vec::new()).unwrap();
	assert!(!io.wants_read());
	io.sent(io.outgoing_len() - 3);
	assert!(io.wants_read());
	assert_eq!(crate::drive::flush(&mut io), b"dio");
}

#[test]
#[should_panic(expected = "sent more bytes than queued")]
fn cannot_report_more_than_queued() {
	let mut io = Io::client([0; 32]);
	io.sent(io.outgoing_len() + 1);
}

#[test]
fn send_oom_preserves_header_history() {
	let mut io = Io::greeted();
	let message = || MessagePayload {
		type_id: 9,
		message_stream_id: 1,
		data: Bytes::from_static(b"video"),
		..MessagePayload::new()
	};
	let send = |io: &mut Io| io.send(api::Frame::Video, message().data, message().timestamp, Some(1));
	let result = fail_next(|| send(&mut io));
	assert!(matches!(result, Err(Error::OutOfMemory)));
	assert_eq!(io.outgoing_len(), 0);
	io.assert_bounded();

	// A retry still needs a full header. A compressed one would reference an unsent packet.
	send(&mut io).unwrap();
	let mut reference = crate::chunk_io::ChunkSerializer::new();
	assert_eq!(flush(&mut io), reference.serialize(&message(), false).unwrap());
}

#[test]
fn answer_oom_preserves_the_entire_reply_group_and_header_history() {
	let answer = |io: &mut Io| io.core.decide(&mut api::ServerSession::new(), api::Decision::Play, 0);
	let mut reference = Io::greeted();
	answer(&mut reference).unwrap();
	let expected = flush(&mut reference);

	for index in 0.. {
		let mut io = Io::greeted();
		let (result, failed) = fail_after(index, || answer(&mut io));
		if !failed {
			result.unwrap();
			assert_eq!(flush(&mut io), expected);
			assert!(index > 1);
			break;
		}
		let error = io.error(result.unwrap_err());
		assert!(matches!(
			error,
			Error::OutOfMemory | Error::Amf0(crate::amf0::Amf0SerializationError::OutOfMemory)
		));
		assert_eq!(io.outgoing_len(), 0);
		assert!(io.wants_read());
		io.assert_bounded();
		answer(&mut io).unwrap();
		assert_eq!(flush(&mut io), expected);
	}
}

#[test]
fn handshake_oom_retains_the_stage_and_the_previous_output() {
	let opening = crate::drive::opening(1);
	let mut expected = vec![7];
	expected.extend(crate::drive::opening(2));
	expected.extend_from_slice(&opening[1..]);
	for index in 0.. {
		let mut handshake = api::Handshake::seeded(crate::drive::seed(2));
		let mut out = vec![7];
		let (result, failed) = fail_after(index, || handshake.process(&opening, &mut out));
		if !failed {
			assert!(!result.unwrap());
			assert_eq!(out, expected);
			break;
		}
		assert!(matches!(result, Err(api::HandshakeError::OutOfMemory)));
		assert_eq!(out, [7]);
		assert!(handshake.remaining().is_empty());
		assert!(!handshake.process(&opening, &mut out).unwrap());
		assert_eq!(out, expected);
	}
}

#[test]
fn client_setup_oom_never_queues_a_partial_opening() {
	for index in 0.. {
		let (mut io, failed) = fail_after(index, || Io::client(crate::drive::seed(1)));
		if !failed {
			assert_eq!(flush(&mut io), crate::drive::opening(1));
			break;
		}
		assert_eq!(io.outgoing_len(), 0);
		assert!(matches!(io.read(&[3]), Err(Error::OutOfMemory)));
	}
}

#[test]
fn read_oom_retains_the_unfinished_header() {
	let mut publisher = crate::server::test::greeted_publisher();
	let header = [4, 0, 0, 33, 0, 0, 3, 9, 1, 0, 0, 0];
	publisher.io().read(&header[..6]).unwrap();
	assert_eq!(publisher.poll_message(crate::drive::NOW).unwrap(), None);
	let mut rest = Vec::from(&header[6..]);
	rest.extend_from_slice(b"abc");
	// Force growth even when the previous connect command left spare capacity.
	rest.extend([0xc4, 1, 2, 3].repeat(4096));
	assert!(matches!(
		fail_next(|| publisher.io().read(&rest)),
		Err(Error::OutOfMemory)
	));
	assert!(publisher.io().wants_read());
	publisher.io().read(&rest).unwrap();
	assert_eq!(
		publisher.poll_message(crate::drive::NOW).unwrap(),
		Some(crate::server::Message::Video {
			data: Bytes::from_static(b"abc"),
			timestamp: RtmpTimestamp::new(33)
		})
	);
}

#[test]
fn one_write_reuses_media_slots_across_replies_in_wire_order() {
	// RTMP 5.3.1.2. Full header on CSID 4, then delta 1, then implicit deltas.
	// The expected bytes are independent of both generated encoders.
	let mut io = Io::greeted();
	let mut expected = Vec::new();
	for n in 1u8..=12 {
		let data = [n, n, n];
		io.send(
			api::Frame::Video,
			Bytes::copy_from_slice(&data),
			RtmpTimestamp::new(u32::from(n)),
			Some(1),
		)
		.unwrap();
		match n {
			1 => expected.extend([4, 0, 0, 1, 0, 0, 3, 9, 1, 0, 0, 0]),
			2 => expected.extend([0x84, 0, 0, 1]),
			_ => expected.push(0xc4),
		}
		expected.extend(data);
		if n % 2 == 0 {
			io.queue_reply(vec![0xee, n]).unwrap();
			expected.extend([0xee, n]);
		}
		io.assert_bounded();
		if n % 3 == 0 {
			let mut slices = [IoSlice::new(&[]); 5];
			let used = io.outgoing_slices(&mut slices);
			let view = slices[..used]
				.iter()
				.flat_map(|slice| slice.iter().copied())
				.collect::<Vec<_>>();
			assert!(expected.starts_with(&view));
			let sent = view.len() - 1;
			io.sent(sent);
			expected.drain(..sent);
		}
	}
	assert_eq!(flush(&mut io), expected);
	io.assert_bounded();
}

#[test]
fn queue_reply_oom_preserves_the_read_barrier() {
	let mut io = Io::greeted();
	let packet = vec![1, 2, 3];
	let result = fail_next(|| io.queue_reply(packet));
	assert!(matches!(result, Err(Error::OutOfMemory)));
	assert_eq!(io.outgoing_len(), 0);
	assert!(io.wants_read());
	io.assert_bounded();
	io.queue_reply(vec![4, 5]).unwrap();
	assert_eq!(flush(&mut io), [4, 5]);
	assert!(io.wants_read());
}

#[test]
fn media_handle_oom_keeps_the_queued_frame_and_the_next_delta() {
	let mut io = Io::greeted();
	let send = |io: &mut Io, time| {
		io.send(
			api::Frame::Audio,
			Bytes::from_static(b"x"),
			RtmpTimestamp::new(time),
			Some(1),
		)
	};
	send(&mut io, 1).unwrap();
	let before = io.outgoing_len();
	assert!(matches!(fail_next(|| send(&mut io, 2)), Err(Error::OutOfMemory)));
	assert_eq!(io.outgoing_len(), before);
	io.assert_bounded();
	send(&mut io, 3).unwrap();
	assert_eq!(
		flush(&mut io),
		[5, 0, 0, 1, 0, 0, 1, 8, 1, 0, 0, 0, b'x', 0x85, 0, 0, 2, b'x']
	);
}
