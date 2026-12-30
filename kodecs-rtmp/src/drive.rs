//! Drivers for the property tests and the `session` fuzz target: one connection over a peer's
//! bytes, with everything it sent decoded.

pub(crate) mod client;
pub(crate) mod server;

use crate::amf0::Amf0Value;
use crate::chunk_io::ChunkDeserializer;
use crate::messages::RtmpMessage;
use crate::{Error, Io};
use bytes::Bytes;
use std::io::IoSlice;
use std::time::Duration;

pub(crate) const NOW: Duration = Duration::from_millis(1234);
pub(crate) const SEED: [u8; 32] = [7; 32];
/// A frame a role sends, long enough to span two chunks.
pub(crate) const FRAME: Bytes = Bytes::from_static(&[0x27; 5000]);
/// The length of a side's whole handshake: its version byte and two packets.
pub(crate) const HANDSHAKE: usize = 1 + 2 * 1536;

/// A handshake seed that repeats `seed`.
pub(crate) fn seed(seed: u64) -> [u8; 32] {
	std::array::from_fn(|index| seed.to_le_bytes()[index % 8])
}

/// Packets 0 and 1 of the handshake that `number` seeds.
pub(crate) fn opening(number: u64) -> Vec<u8> {
	let mut bytes = Vec::new();
	crate::api::Handshake::seeded(seed(number)).start(&mut bytes).unwrap();
	bytes
}

/// A connection as its driver and its peer saw it.
#[derive(Debug, PartialEq)]
pub(crate) struct Outcome<S> {
	pub(crate) handshake: Vec<u8>,
	pub(crate) replies: Replies,
	/// What the driver was handed. It stops at an error or the end.
	pub(crate) seen: Vec<S>,
}

/// Our bytes as the peer decodes them.
#[derive(Default)]
pub(crate) struct Replies {
	decoder: ChunkDeserializer,
	/// Every message but acknowledgements, with its timestamp and stream.
	pub(crate) messages: Vec<(u32, u32, RtmpMessage)>,
	/// Acknowledgements report the bytes received, so they follow the reads.
	pub(crate) acks: Vec<u32>,
}

/// Acknowledgements aside, as they depend on how the peer's bytes split.
impl PartialEq for Replies {
	fn eq(&self, other: &Self) -> bool {
		self.messages == other.messages
	}
}

impl std::fmt::Debug for Replies {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		self.messages.fmt(f)
	}
}

impl Replies {
	pub(crate) fn receive(&mut self, bytes: &[u8]) {
		self.decoder.push(bytes).unwrap();
		while let Some(payload) = self.decoder.get_next_message(&[]).expect("replies decode") {
			let mut message = payload.to_owned_message().expect("replies decode");
			match &mut message {
				RtmpMessage::Acknowledgement { sequence_number } => {
					self.acks.push(*sequence_number);
					continue;
				}
				RtmpMessage::SetChunkSize { size } => self.decoder.set_max_chunk_size(*size as usize).unwrap(),
				// The numbers a server echoes from its client.
				RtmpMessage::Amf0Command {
					transaction_id,
					additional_arguments,
					..
				} => {
					settle(transaction_id);
					for argument in additional_arguments {
						if let Amf0Value::Object(properties) = argument
							&& let Some(Amf0Value::Number(encoding)) = properties.get_mut("objectEncoding")
						{
							settle(encoding);
						}
					}
				}
				_ => {}
			}
			self.messages
				.push((payload.timestamp.value, payload.message_stream_id, message));
		}
	}
}

/// Replaces a NaN, which would make an outcome differ from itself.
fn settle(number: &mut f64) {
	if number.is_nan() {
		*number = -1.0;
	}
}

/// Drops what is queued, returning it.
pub(crate) fn flush(io: &mut Io) -> Vec<u8> {
	let mut bytes = Vec::with_capacity(io.outgoing_len());
	while io.outgoing_len() != 0 {
		let mut slices = [IoSlice::new(&[]); 16];
		let n = io.outgoing_slices(&mut slices);
		assert!(n > 0);
		let start = bytes.len();
		for slice in &slices[..n] {
			bytes.extend_from_slice(slice);
		}
		io.sent(bytes.len() - start);
	}
	bytes
}

/// The loop every driver runs, over the peer's bytes one read at a time.
struct Driver<S, I> {
	reads: I,
	sent: Vec<u8>,
	seen: Vec<S>,
}

impl<'a, S, I: Iterator<Item = &'a [u8]>> Driver<S, I> {
	fn new(reads: I) -> Self {
		Self {
			reads,
			sent: Vec::new(),
			seen: Vec::new(),
		}
	}

	/// Sends what an exhausted connection holds and reads once more, returning whether there was
	/// anything to read.
	fn exchange(&mut self, io: &mut Io) -> bool {
		io.assert_bounded();
		self.sent.extend(flush(io));
		assert!(io.wants_read(), "an exhausted connection waits");
		let Some(read) = self.reads.next() else {
			return false;
		};
		io.read(read).unwrap();
		true
	}

	/// Sends the last of a connection that is over.
	fn finish(&mut self, io: &mut Io, last: S) {
		self.seen.push(last);
		self.sent.extend(flush(io));
		assert!(matches!(io.read(&[0]), Err(Error::Ended)));
	}

	/// Stops after an operation consumed its connection while returning an error.
	fn stop(&mut self, last: S) {
		self.seen.push(last);
	}

	fn outcome(mut self) -> Outcome<S> {
		let chunks = self.sent.split_off(self.sent.len().min(HANDSHAKE));
		let mut replies = Replies::default();
		replies.receive(&chunks);
		Outcome {
			handshake: self.sent,
			replies,
			seen: self.seen,
		}
	}
}
