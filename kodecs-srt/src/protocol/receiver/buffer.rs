mod payloads;
use payloads::Payloads;

use std::{ops::Range, time::Duration};

use bytes::{Bytes, BytesMut};

use super::{DataPacketAction, DataPacketError};
use crate::{Instant, api, options::PacketCount, packet::*, protocol::time::TimeBase};

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct MessageError {
	pub too_late_packets: Range<SeqNumber>,
	pub delay: Duration,
}

/// The packets that wait for their playout. [`api::Store`] knows them by their places in the
/// stream, and decides what is missing, due, or too late.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct ReceiveBuffer {
	pub(super) store: api::Store,
	payloads: Payloads,
}

impl ReceiveBuffer {
	pub(super) fn new(
		peer_clock: TimeBase,
		tsbpd_latency: Duration,
		too_late_packet_drop: bool,
		init_seq_num: SeqNumber,
		max_buffer_size: PacketCount,
	) -> Self {
		let playout = api::Playout {
			sequence: init_seq_num.0,
			packets: max_buffer_size.0 as usize,
			latency: tsbpd_latency.as_nanos(),
			drops_late: too_late_packet_drop,
		};
		Self {
			store: api::Store::new(playout, peer_clock),
			payloads: Payloads::default(),
		}
	}

	fn sequence(&self, place: u64) -> SeqNumber {
		SeqNumber::new_truncate(self.store.sequence(place))
	}

	/// Data Sequence Number of the packet following the last acknowledged packet: the first loss,
	/// or the next packet without one.
	pub(super) fn next_ack_dsn(&self) -> SeqNumber {
		self.sequence(self.store.next())
	}

	/// Panics if the store and the payloads disagree on what arrived.
	#[cfg(any(test, feature = "fuzz"))]
	pub(super) fn assert_bounded(&self) {
		let (start, end) = (self.store.start(), self.store.end());
		assert_eq!((end - start) as usize, self.store.len());
		assert!((start..=end).contains(&self.store.next()));
		let mut held = 0;
		for place in start..end {
			assert_eq!(self.store.holds(place), self.payloads.holds(place), "place {place}");
			held += usize::from(self.store.holds(place));
		}
		assert_eq!(held, self.payloads.len(), "a payload outlives its packet");
		assert_eq!(held == 0, self.store.is_drained());
		assert_eq!(self.store.pages(), self.payloads.pages());
		assert!(self.store.pages() <= self.store.len().div_ceil(64) + 1);
	}

	/// Discard everything buffered, moving past it so a late copy is not taken as new.
	pub(super) fn clear(&mut self) {
		self.store.clear();
		self.payloads.advance(self.store.start());
	}

	/// Drop what only another packet could complete, once none can arrive, so the buffer drains as
	/// soon as the rest is due.
	pub(super) fn finish(&mut self) {
		let end = self.store.finish();
		self.payloads.truncate(end);
		self.payloads.advance(self.store.start());
	}

	pub(super) fn push_packet(&mut self, now: Instant, data: DataPacket) -> Result<DataPacketAction, DataPacketError> {
		let seq_number = data.seq_number;
		let arrival = api::Arrival {
			stamp: data.timestamp.as_micros(),
			message: data.message_number.0,
			first: data.message_loc.contains(PacketLocation::FIRST),
			last: data.message_loc.contains(PacketLocation::LAST),
		};
		let stored = self.store.push(now.nanos(), seq_number.0, arrival);
		let place = match stored {
			api::Stored::Late => {
				return Err(DataPacketError::PacketTooLate {
					seq_number,
					seq_number_0: self.sequence(self.store.start()),
				});
			}
			api::Stored::Full => {
				return Err(DataPacketError::BufferFull {
					seq_number,
					buffer_size: self.store.len(),
				});
			}
			api::Stored::Early(buffer_required) => {
				return Err(DataPacketError::PacketTooEarly {
					seq_number,
					buffer_available: self.store.available(),
					buffer_required,
				});
			}
			api::Stored::Duplicate => return Err(DataPacketError::DiscardedDuplicate { seq_number }),
			api::Stored::Next(place) | api::Stored::Repaired(place) | api::Stored::Gap(_, place) => place,
		};
		// Storing it can drop what precedes it, or itself.
		let start = self.store.start();
		self.payloads.advance(start);
		if place >= start {
			self.payloads.insert(place, data.payload);
		}
		Ok(match stored {
			api::Stored::Gap(first, _) => {
				let lost = api::range(self.sequence(first), seq_number);
				DataPacketAction::ReceivedWithLoss(lost.expect("a gap has packets"))
			}
			stored => DataPacketAction::Received {
				lrsn: self.next_ack_dsn(),
				recovered: matches!(stored, api::Stored::Repaired(_)),
			},
		})
	}

	pub(super) fn pop_next_message(&mut self, now: Instant) -> Result<Option<(Instant, Bytes)>, MessageError> {
		let result = match self.store.pop(now.nanos()) {
			api::Pop::Wait => Ok(None),
			api::Pop::Message(time, start, count) => {
				Ok(Some((Instant::from_nanos(time), self.take_message(start, count))))
			}
			api::Pop::Late(start, end, by) => Err(MessageError {
				too_late_packets: self.sequence(start)..self.sequence(end),
				delay: Duration::from_micros(u64::try_from(by).unwrap_or(0)),
			}),
		};
		self.payloads.advance(self.store.start());
		result
	}

	fn take_message(&mut self, start: u64, count: usize) -> Bytes {
		let mut take = |place| self.payloads.take(place).expect("a packet has its payload");
		let first = take(start);
		if count == 1 {
			return first;
		}
		let mut message = BytesMut::from(&first[..]);
		for place in start + 1..start + count as u64 {
			message.extend_from_slice(&take(place));
		}
		message.freeze()
	}

	/// Returns how many packets were actually dropped
	pub(super) fn drop_packets(&mut self, range: Range<SeqNumber>) -> usize {
		let count = self.store.forget(range.start.0, range.end.0);
		self.payloads.advance(self.store.start());
		count as usize
	}
}

#[cfg(test)]
mod test;
