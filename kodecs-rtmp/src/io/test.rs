use super::*;
use crate::amf0::allocation::fail_next;
use crate::drive::flush;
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
		io.send(payload).unwrap();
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
	let message = || MessagePayload {
		type_id: 8,
		data: Bytes::from_static(b"audio"),
		..MessagePayload::new()
	};
	io.send(message()).unwrap();
	io.sent(1);
	io.queue_reply(vec![0; 5]).unwrap();
	io.send(message()).unwrap();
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
	let result = fail_next(|| io.send(message()));
	assert!(matches!(result, Err(Error::OutOfMemory)));
	assert_eq!(io.outgoing_len(), 0);
	io.assert_bounded();

	// A retry still needs a full header. A compressed one would reference an unsent packet.
	io.send(message()).unwrap();
	let mut reference = crate::chunk_io::ChunkSerializer::new();
	assert_eq!(flush(&mut io), reference.serialize(&message(), false).unwrap());
}

#[test]
fn answer_oom_precedes_the_write() {
	let mut io = Io::greeted();
	let mut called = false;
	let result = fail_next(|| {
		io.answer(&[], |link, _| {
			called = true;
			link.command(b"reply", 0)
		})
	});
	assert!(matches!(result, Err(Error::OutOfMemory)));
	assert!(!called);
	assert_eq!(io.outgoing_len(), 0);
	assert!(io.wants_read());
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
