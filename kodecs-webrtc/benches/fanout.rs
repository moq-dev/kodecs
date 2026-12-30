//! What each viewer of one shared history costs: the time to seal every packet for it, and the
//! memory it keeps.
//!
//! Run with `cargo bench -p kodecs-webrtc --bench fanout`.
use bytes::Bytes;
use kodecs_webrtc::{CodecPacket, SharedRing, SrtpKey, SrtpProfile, SrtpSender, Stream, ViewerCursor};
use std::num::NonZeroU16;
use swole::bench;

const VIEWERS: [usize; 4] = [1, 16, 128, 1000];
/// A payload that fills a 1200-byte datagram.
const PAYLOAD: usize = 1160;
/// About a second of 30 Mbps video, as moq-webrtc keeps to answer NACKs.
const HISTORY: u16 = 3000;

struct Room {
	ring: SharedRing,
	payload: Bytes,
	viewers: Vec<(ViewerCursor, SrtpSender)>,
	/// Every viewer seals into the one buffer.
	out: Vec<u8>,
}

fn viewers(ring: &SharedRing, profile: SrtpProfile, count: usize) -> Vec<(ViewerCursor, SrtpSender)> {
	let salt = if profile == SrtpProfile::AeadAes128Gcm { 12 } else { 14 };
	(0..count)
		.map(|i| {
			let stream = |ssrc, payload_type| Stream {
				ssrc,
				payload_type,
				first_sequence: 0,
			};
			let cursor = ring.subscribe(stream(1, 96), stream(2, 97), 0).unwrap();
			let key = SrtpKey::new(profile, (i as u128).to_be_bytes(), &[7; 14][..salt]).unwrap();
			(cursor, SrtpSender::new(key))
		})
		.collect()
}

fn room(profile: SrtpProfile, count: usize) -> Room {
	let mut ring = SharedRing::new(NonZeroU16::new(HISTORY).unwrap()).unwrap();
	let payload = Bytes::from(vec![7; PAYLOAD]);
	let viewers = viewers(&ring, profile, count);
	push(&mut ring, &payload);
	let mut room = Room {
		ring,
		payload,
		viewers,
		out: vec![0; 1500],
	};
	// A source's first packet makes its entry.
	send(&mut room);
	for (cursor, sender) in &mut room.viewers {
		sender
			.retransmit(&room.ring, cursor, 0, 0, &[], &mut room.out)
			.unwrap()
			.unwrap();
	}
	room
}

fn push(ring: &mut SharedRing, payload: &Bytes) {
	ring.push(CodecPacket {
		payload: payload.clone(),
		marker: false,
		timestamp: 0,
	})
	.unwrap();
}

fn send(room: &mut Room) {
	for (cursor, sender) in &mut room.viewers {
		sender.send(&room.ring, cursor, 0, &[], &mut room.out).unwrap().unwrap();
	}
}

fn gcm(count: usize) -> Room {
	room(SrtpProfile::AeadAes128Gcm, count)
}

fn cm(count: usize) -> Room {
	room(SrtpProfile::Aes128CmSha1_80, count)
}

/// Publish one packet and seal it for each viewer.
#[bench(args = VIEWERS, setup = gcm, items = |count| count)]
fn fanout_gcm(room: &mut Room) {
	push(&mut room.ring, &room.payload);
	send(room);
}

#[bench(args = VIEWERS, setup = cm, items = |count| count)]
fn fanout_cm(room: &mut Room) {
	push(&mut room.ring, &room.payload);
	send(room);
}

/// Answer a NACK from each viewer.
#[bench(args = VIEWERS, setup = gcm, items = |count| count)]
fn retransmit_gcm(room: &mut Room) {
	for (cursor, sender) in &mut room.viewers {
		sender
			.retransmit(&room.ring, cursor, 0, 0, &[], &mut room.out)
			.unwrap()
			.unwrap();
	}
}

fn ring(count: usize) -> (SharedRing, usize) {
	(SharedRing::new(NonZeroU16::new(HISTORY).unwrap()).unwrap(), count)
}

/// Add viewers to a history. What they retain is their whole share of it.
#[bench(args = VIEWERS, setup = ring, items = |count| count)]
fn subscribe_gcm((ring, count): &mut (SharedRing, usize)) -> Vec<(ViewerCursor, SrtpSender)> {
	viewers(ring, SrtpProfile::AeadAes128Gcm, *count)
}

fn main() {
	swole::main();
}
