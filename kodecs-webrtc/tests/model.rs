#![forbid(unsafe_code)]
use bytes::Bytes;
use klaw::{Disabled, History, ReplayCx};
use kodecs_webrtc::{
	CodecPacket, Error, Extension, Nack, RtpPacket, SharedRing, Stream, ViewerCursor, write_transport_cc,
};
use std::num::NonZeroU16;

const CAPACITY: usize = 2;
const MEDIA: Stream = Stream {
	ssrc: 1,
	payload_type: 96,
	first_sequence: 65534,
};
const RTX: Stream = Stream {
	ssrc: 2,
	payload_type: 97,
	first_sequence: 65535,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	Push,
	Subscribe,
	Resubscribe,
	Send,
	/// PID 65534 plus BLP bits for 65535, 0 and 1.
	Nack,
}

/// Unbounded reference: payload n is the byte n, and nothing here wraps an index.
#[derive(Debug)]
struct State {
	ring: SharedRing,
	viewer: Option<ViewerCursor>,
	pushed: usize,
	next: usize,
	/// Payloads in the order this viewer sent them, so position is sequence.
	sent: Vec<usize>,
	/// How many of those precede the last skip.
	skipped: usize,
	resent: u16,
	/// Coverage: a retransmission past the sequence wrap, and a viewer that fell behind.
	wrapped: bool,
	lagged: bool,
}

struct RingModel;

impl State {
	fn send(&mut self, cx: &mut ReplayCx) -> Result<(), Disabled> {
		let viewer = self.viewer.as_mut().ok_or(Disabled)?;
		let mut scratch = [0; 12];
		// A short scratch must not consume the packet.
		let short = viewer.send(&self.ring, 0, &[], &mut [0; 11]).err();
		let got = viewer.send(&self.ring, 0, &[], &mut scratch);
		let ok = if self.next == self.pushed {
			short.is_none() && matches!(got, Ok(None))
		} else if self.next + CAPACITY < self.pushed {
			self.lagged = true;
			short == Some(Error::Sequence) && matches!(got, Err(Error::Sequence))
		} else {
			let packet = got.unwrap().unwrap();
			let header = RtpPacket::parse(packet.header).unwrap().header;
			let sequence = MEDIA.first_sequence.wrapping_add(self.sent.len() as u16);
			let ok = short == Some(Error::Short)
				&& packet.payload[..] == [self.next as u8]
				&& packet.osn.is_none()
				&& header.ssrc == MEDIA.ssrc
				&& header.sequence == sequence
				&& header.timestamp == self.next as u32 + 10;
			self.sent.push(self.next);
			self.next += 1;
			ok
		};
		cx.require(ok, "send matches the reference");
		Ok(())
	}

	fn nack(&mut self, cx: &mut ReplayCx) -> Result<(), Disabled> {
		let nack = Nack { pid: 65534, blp: 0b111 };
		let sequences: Vec<_> = nack.sequences().collect();
		cx.require(sequences == [65534, 65535, 0, 1], "NACK bits wrap");
		let viewer = self.viewer.as_mut().ok_or(Disabled)?;
		let mut ok = true;
		for (i, sequence) in sequences.into_iter().enumerate() {
			let mut scratch = [0; 12];
			let got = viewer.retransmit(&self.ring, sequence, 0, &[], &mut scratch).unwrap();
			// Only packets this viewer sent since its last skip and the ring still holds.
			let sent = self
				.sent
				.get(i)
				.filter(|&&index| i >= self.skipped && index + CAPACITY >= self.pushed);
			let Some(&index) = sent else {
				ok &= got.is_none();
				continue;
			};
			let Some(packet) = got else {
				ok = false;
				continue;
			};
			let header = RtpPacket::parse(packet.header).unwrap().header;
			ok &= packet.payload[..] == [index as u8]
				&& packet.osn == Some(sequence.to_be_bytes())
				&& header.ssrc == RTX.ssrc
				&& header.sequence == RTX.first_sequence.wrapping_add(self.resent)
				&& header.timestamp == index as u32 + 10;
			self.resent += 1;
			self.wrapped |= sequence == 0;
		}
		cx.require(ok, "retransmit matches the reference");
		Ok(())
	}
}

impl History for RingModel {
	type Event = Event;
	type Observation = State;
	fn events(&self, _: &[Event], _: &State, out: &mut Vec<Event>) {
		out.extend([
			Event::Push,
			Event::Subscribe,
			Event::Resubscribe,
			Event::Send,
			Event::Nack,
		]);
	}
	fn replay(&self, history: &[Event], cx: &mut ReplayCx) -> Result<State, Disabled> {
		let mut state = State {
			ring: SharedRing::new(NonZeroU16::new(CAPACITY as u16).unwrap()).unwrap(),
			viewer: None,
			pushed: 0,
			next: 0,
			sent: vec![],
			skipped: 0,
			resent: 0,
			wrapped: false,
			lagged: false,
		};
		for event in history {
			match event {
				Event::Push => {
					let packet = CodecPacket {
						payload: Bytes::from(vec![state.pushed as u8]),
						marker: true,
						timestamp: state.pushed as u32,
					};
					state.ring.push(packet).unwrap();
					state.pushed += 1;
				}
				Event::Subscribe => {
					state.viewer = Some(state.ring.subscribe(MEDIA, RTX, 10).unwrap());
					state.next = state.pushed;
					state.sent.clear();
					state.skipped = 0;
					state.resent = 0;
				}
				Event::Resubscribe => {
					let viewer = state.viewer.as_mut().ok_or(Disabled)?;
					viewer.resubscribe(&state.ring).unwrap();
					state.next = state.pushed;
					state.skipped = state.sent.len();
				}
				Event::Send => state.send(cx)?,
				Event::Nack => state.nack(cx)?,
			}
		}
		let len = state.ring.len();
		let expected = state.pushed.min(CAPACITY);
		cx.require(len == expected, "bounded history");
		Ok(state)
	}
}

#[test]
fn klaw_checks_viewer_against_reference() {
	// Eight events are the fewest that retransmit past the wrap.
	klaw::history(RingModel)
		.up_to(8)
		.cover("wrapped", |_, state| state.wrapped)
		.cover("lagged", |_, state| state.lagged)
		.check()
		.unwrap();
}

/// Viewers of one ring share payload storage and keep separate sequence spaces.
#[test]
fn viewers_share_payloads() {
	let mut ring = SharedRing::new(NonZeroU16::new(4).unwrap()).unwrap();
	let mut a = ring.subscribe(MEDIA, RTX, 0).unwrap();
	let other = Stream {
		first_sequence: 7,
		..MEDIA
	};
	let mut b = ring.subscribe(other, RTX, 5).unwrap();
	let payload = Bytes::from(vec![1, 2, 3]);
	let packet = CodecPacket {
		payload: payload.clone(),
		marker: false,
		timestamp: 0,
	};
	ring.push(packet).unwrap();
	for (viewer, sequence) in [(&mut a, 65534), (&mut b, 7)] {
		let mut scratch = [0; 20];
		let value = write_transport_cc(sequence);
		let extensions = [Extension { id: 3, value: &value }];
		let sent = viewer.send(&ring, 0xbede, &extensions, &mut scratch).unwrap().unwrap();
		assert_eq!(sent.payload.as_ptr(), payload.as_ptr());
		let parsed = RtpPacket::parse(sent.header).unwrap();
		assert_eq!(parsed.header.sequence, sequence);
		assert_eq!(parsed.extensions, extensions);
		let mut scratch = [0; 12];
		let again = viewer
			.retransmit(&ring, sequence, 0, &[], &mut scratch)
			.unwrap()
			.unwrap();
		assert_eq!(again.payload.as_ptr(), payload.as_ptr());
	}
	// A cursor only works with the ring that issued it.
	let foreign = SharedRing::new(NonZeroU16::new(4).unwrap()).unwrap();
	assert_eq!(a.send(&foreign, 0, &[], &mut [0; 12]).err(), Some(Error::Sequence));
}
