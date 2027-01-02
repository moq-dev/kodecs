//! Flow control and aborts on a whole connection.

use super::*;
use crate::api::Control;
use crate::chunk_io::{ChunkDeserializer, ChunkSerializer};
use crate::drive::Replies;
use crate::messages::{MessagePayload, RtmpMessage};

const NOW: u32 = 3;

/// Drive the native link directly to simulate a full 32-bit window without
/// allocating the corresponding gigabytes of peer input.
struct Peer {
	link: api::Link,
	deserializer: ChunkDeserializer,
}

fn connection() -> Peer {
	Peer {
		link: api::Link::new(),
		deserializer: ChunkDeserializer::new(),
	}
}

fn flush(io: &mut Peer) -> Vec<u8> {
	io.link.take().unwrap_or_default()
}

fn control(io: &mut Peer, message: Control) -> Vec<u8> {
	io.link.control(&mut io.deserializer.assembler, message, NOW).unwrap();
	flush(io)
}

fn acknowledged(io: &mut Peer, replies: &mut Replies) -> Vec<u32> {
	io.link.acknowledge(NOW).unwrap();
	replies.receive(&flush(io));
	std::mem::take(&mut replies.acks)
}

fn sent(replies: &mut Replies, bytes: &[u8]) -> Vec<RtmpMessage> {
	replies.receive(bytes);
	replies.messages.drain(..).map(|(_, _, message)| message).collect()
}

/// Set Peer Bandwidth (RTMP 5.4.5) is answered with the window it implies when that differs
/// from the window last announced. Soft limits only lower the limit, and Dynamic ones apply
/// only over a Hard one.
#[test]
fn a_bandwidth_limit_announces_changed_windows() {
	use crate::messages::PeerBandwidthLimitType::{Dynamic, Hard, Soft};
	let mut io = connection();
	let mut replies = Replies::default();
	io.link
		.send(api::Reply::Control(Control::Window(2500)), NOW, 0, false)
		.unwrap();
	sent(&mut replies, &flush(&mut io));
	// Each limit and the window it announces.
	for (size, limit_type, announced) in [
		(1000, Dynamic, None),
		(2500, Soft, None),
		(1000, Hard, Some(1000)),
		(1000, Hard, None),
		(5000, Soft, None),
		(500, Soft, Some(500)),
		(800, Dynamic, None),
		(900, Hard, Some(900)),
		(700, Dynamic, Some(700)),
	] {
		let case = format!("{size} {limit_type:?}");
		let limit = RtmpMessage::SetPeerBandwidth { size, limit_type };
		let answer = control(&mut io, limit.control().unwrap());
		let expected: Vec<_> = announced
			.map(|size| RtmpMessage::WindowAcknowledgement { size })
			.into_iter()
			.collect();
		assert_eq!(sent(&mut replies, &answer), expected, "{case}");
	}
}

/// A peer's maximal window is reached past 2^32 bytes received, and the acknowledgement carries
/// the cumulative count modulo 2^32.
#[test]
fn a_maximal_window_acknowledges_the_cumulative_count() {
	let mut io = connection();
	let mut replies = Replies::default();
	assert!(control(&mut io, Control::Window(8)).is_empty());
	io.link.receive(8);
	assert_eq!(acknowledged(&mut io, &mut replies), [8]);
	io.link.receive(u32::MAX - 1);
	assert!(control(&mut io, Control::Window(u32::MAX)).is_empty());
	assert!(acknowledged(&mut io, &mut replies).is_empty());
	io.link.receive(1);
	assert_eq!(acknowledged(&mut io, &mut replies), [7]);
	assert!(acknowledged(&mut io, &mut replies).is_empty());
}

/// A zero window would acknowledge every read, so it disables them.
#[test]
fn a_zero_window_acknowledges_nothing() {
	let mut io = connection();
	let mut replies = Replies::default();
	for (size, due) in [(1, true), (0, false)] {
		control(&mut io, Control::Window(size));
		io.link.receive(100);
		assert_eq!(!acknowledged(&mut io, &mut replies).is_empty(), due);
	}
}

/// An abort drops the message its chunk stream was receiving, and no other.
#[test]
fn an_abort_drops_only_the_named_message() {
	let mut peer = ChunkSerializer::default();
	let mut payload = |type_id, byte| {
		let payload = MessagePayload {
			timestamp: RtmpTimestamp::new(NOW),
			type_id,
			message_stream_id: 1,
			data: vec![byte; 200].into(),
		};
		(peer.serialize(&payload, true).unwrap(), payload)
	};
	let (dropped, _) = payload(9, 0xa1);
	let (kept, kept_payload) = payload(8, 0xb2);
	let (replacement, replacement_payload) = payload(9, 0xc3);
	// Each message's full header and first 128-byte chunk.
	let first = 12 + 128;

	let mut io = connection();
	for bytes in [&dropped[..first], &kept[..first]] {
		assert_eq!(io.deserializer.get_next_message(bytes).unwrap(), None);
	}
	// The low six bits of a chunk's first byte name its chunk stream.
	let stream_id = u32::from(dropped[0] & 0x3f);
	assert!(control(&mut io, Control::Abort(stream_id)).is_empty());
	for (bytes, payload) in [(&replacement[..], replacement_payload), (&kept[first..], kept_payload)] {
		assert_eq!(io.deserializer.get_next_message(bytes).unwrap(), Some(payload));
	}
}
