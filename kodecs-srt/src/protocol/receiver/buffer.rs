use std::{
	collections::{BTreeMap, VecDeque},
	convert::TryFrom,
	ops::Range,
	time::Duration,
};

use crate::Instant;

use bytes::{Bytes, BytesMut};

use crate::{options::PacketCount, packet::*, protocol::time::TimeBase};

use super::{
	DataPacketAction, DataPacketError,
	time::{ClockAdjustment, SynchronizedRemoteClock},
};

/// Consecutive missing packets, which were found missing together and are always reported together.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct Loss {
	/// One past the last missing packet.
	end: SeqNumber,
	feedback_time: Instant,
}

impl Loss {
	fn ready_for_feedback(&self, now: Instant, rtt_mean: TimeSpan) -> bool {
		now > self.feedback_time + rtt_mean
	}
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct MessageError {
	pub too_late_packets: Range<SeqNumber>,
	pub delay: TimeSpan,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(super) struct ReceiveBuffer {
	tsbpd_latency: Duration,
	/// Adds an extra delay to the TSBPD threshold for dropping too late packets
	tsbpd_tolerance: Duration,

	/// The first packet neither released nor dropped.
	start: SeqNumber,
	/// One past the last packet seen.
	end: SeqNumber,

	too_late_packet_drop: bool,
	discarding_fragments: bool,
	permanent_drops: u64,
	remote_clock: SynchronizedRemoteClock,
	/// The packets that arrived, in order. With `lost`, this costs what the peer sent rather than
	/// what its sequence numbers span: anything from `start` to `end` in neither was dropped.
	received: VecDeque<DataPacket>,
	/// The packets still missing, by the first of each run. A received or dropped packet separates
	/// two runs, and a received one follows the last.
	lost: BTreeMap<SeqNumber, Loss>,
	/// The most packets from `start` to `end`.
	max_buffer_size: PacketCount,
}

impl ReceiveBuffer {
	pub(super) fn new(
		peer_clock: TimeBase,
		tsbpd_latency: Duration,
		too_late_packet_drop: bool,
		init_seq_num: SeqNumber,
		max_buffer_size: PacketCount,
	) -> Self {
		Self {
			tsbpd_latency,
			tsbpd_tolerance: Duration::from_millis(5),
			too_late_packet_drop,
			discarding_fragments: false,
			permanent_drops: 0,
			start: init_seq_num,
			end: init_seq_num,
			remote_clock: SynchronizedRemoteClock::new(peer_clock),
			received: VecDeque::new(),
			lost: BTreeMap::new(),
			max_buffer_size,
		}
	}

	/// Whether every packet that arrived was released or dropped.
	pub(super) fn is_drained(&self) -> bool {
		self.received.is_empty()
	}

	/// Data Sequence Number of the packet following the last acknowledged packet: the first loss,
	/// or the next packet without one.
	pub(super) fn next_ack_dsn(&self) -> SeqNumber {
		self.lost.first_key_value().map_or(self.end, |(first, _)| *first)
	}

	/// Panics if the buffer outgrows its capacity, or holds a packet outside its window or twice.
	#[cfg(any(test, feature = "fuzz"))]
	pub(super) fn assert_bounded(&self) {
		assert!(
			self.len() <= usize::from(self.max_buffer_size),
			"{} packets buffered",
			self.len()
		);
		let window = self.end - self.start;
		let offsets = || self.received.iter().map(|data| data.seq_number - self.start);
		assert!(
			offsets().is_sorted_by(|a, b| a < b) && offsets().all(|offset| offset < window),
			"the received packets are out of order or outside {:?}..{:?}",
			self.start,
			self.end
		);
		let mut previous = None;
		for (first, loss) in &self.lost {
			assert!(
				*first - self.start < loss.end - self.start && loss.end - self.start < window,
				"the run {first:?}..{:?} is empty, or no packet follows it before {:?}",
				loss.end,
				self.end
			);
			assert!(
				previous.is_none_or(|end| end < *first),
				"the run at {first:?} touches the one before"
			);
			assert_eq!(
				self.position(*first),
				Err(self.position(loss.end).unwrap_or_else(|index| index)),
				"a received packet is lost too"
			);
			previous = Some(loss.end);
		}
	}

	/// Whether a packet is missing.
	pub(super) fn has_loss(&self) -> bool {
		!self.lost.is_empty()
	}

	/// Discard everything buffered, moving past it so a late copy is not taken as new.
	pub(super) fn clear(&mut self) {
		self.start = self.end;
		self.received.clear();
		self.lost.clear();
	}

	/// Drop what only another packet could complete, once none can arrive, so the buffer drains as
	/// soon as the rest is due.
	pub(super) fn finish(&mut self) {
		let mut count = 0;
		// Without too-late drop, nothing behind a loss may be delivered.
		if !self.too_late_packet_drop {
			let deliverable = self.position(self.next_ack_dsn()).unwrap_or_else(|index| index);
			count += self.received.len() - deliverable;
			self.received.truncate(deliverable);
		}
		count += self.take_losses(self.start..self.end);
		// The last message, when its end never arrived.
		while let Some(last) = self.received.back()
			&& !last.message_loc.contains(PacketLocation::LAST)
		{
			self.received.pop_back();
			count += 1;
		}
		self.permanent_drops += count as u64;
		self.discard_abandoned_prefix();
	}

	pub(super) fn sample_drift(&mut self, now: Instant, ts: TimeStamp) -> Option<ClockAdjustment> {
		self.remote_clock.sample(now, ts)
	}

	/// Buffer available, in packets
	pub(super) fn buffer_available(&self) -> usize {
		usize::from(self.max_buffer_size) - self.len()
	}

	/// Where `received` holds the packet, or would.
	fn position(&self, seq_number: SeqNumber) -> Result<usize, usize> {
		self.received
			.binary_search_by_key(&(seq_number - self.start), |data| data.seq_number - self.start)
	}

	/// The packets the window spans, received or not.
	fn len(&self) -> usize {
		(self.end - self.start) as usize
	}

	pub(super) fn permanent_drops(&self) -> u64 {
		self.permanent_drops
	}

	pub(super) fn push_packet(&mut self, now: Instant, data: DataPacket) -> Result<DataPacketAction, DataPacketError> {
		use std::cmp::Ordering::*;
		self.remote_clock.advance(now);
		let mut offset = data.seq_number - self.start;
		if offset >= SeqNumber::MAX_DIFF {
			return Err(DataPacketError::PacketTooLate {
				seq_number: data.seq_number,
				seq_number_0: self.start,
			});
		}
		if u64::from(offset) >= self.max_buffer_size.0 {
			if self.buffer_available() == 0 {
				return Err(DataPacketError::BufferFull {
					seq_number: data.seq_number,
					buffer_size: self.len(),
				});
			}
			if self.start != self.end || !self.too_late_packet_drop {
				return Err(DataPacketError::PacketTooEarly {
					seq_number: data.seq_number,
					buffer_available: self.buffer_available(),
					buffer_required: offset as usize + 1 - self.len(),
				});
			}
			// The sender can drop a gap without announcing it. A message that started
			// in that gap can never be completed, even if its tail arrives in order.
			self.permanent_drops += u64::from(offset);
			self.start = data.seq_number;
			self.end = data.seq_number;
			self.discarding_fragments = true;
			offset = 0;
		}
		let action = match (offset as usize).cmp(&self.len()) {
			Equal => {
				self.append_data(data);
				DataPacketAction::Received {
					lrsn: self.next_ack_dsn(),
					recovered: false,
				}
			}
			Greater => {
				let lost = self.end..data.seq_number;
				let loss = Loss {
					end: lost.end,
					feedback_time: now,
				};
				self.lost.insert(lost.start, loss);
				self.end = lost.end;
				self.append_data(data);
				DataPacketAction::ReceivedWithLoss(lost.into())
			}
			Less => self.recover_data(data)?,
		};
		if self.discarding_fragments {
			self.discard_abandoned_prefix();
		}
		Ok(action)
	}

	pub(super) fn pop_next_message(&mut self, now: Instant) -> Result<Option<(Instant, Bytes)>, MessageError> {
		self.discard_abandoned_prefix();
		let timestamp = match self.front_ts() {
			Some(timestamp) => timestamp,
			None => return self.drop_too_late_packets(now),
		};

		if now < self.remote_clock.deadline(timestamp, self.tsbpd_latency) {
			return Ok(None);
		}

		let packet_count = match self.message_packet_count_at(0) {
			Some(packet_count) => packet_count,
			None => return self.drop_too_late_packets(now),
		};

		let release_time = self.remote_clock.monotonic_instant_from(timestamp);
		Ok(self
			.release_message(packet_count)
			.map(|payload| (release_time, payload)))
	}

	fn front_ts(&self) -> Option<TimeStamp> {
		self.received
			.front()
			.filter(|d| d.seq_number == self.start)
			.map(|d| d.timestamp)
	}

	/// Takes the message in the first `packet_count` packets.
	fn release_message(&mut self, packet_count: usize) -> Option<Bytes> {
		self.start += packet_count as u32;
		if packet_count == 1 {
			return self.received.pop_front().map(|data| data.payload);
		}
		let mut message = BytesMut::new();
		for data in self.received.drain(..packet_count) {
			message.extend(data.payload);
		}
		Some(message.freeze())
	}

	/// The losses due feedback at `now`, in at most `capacity` loss list entries.
	pub(super) fn prepare_loss_list(
		&mut self,
		now: Instant,
		rtt_mean: TimeSpan,
		capacity: usize,
	) -> Option<CompressedLossList> {
		// Report every loss again a round trip after its last report, by when the repair that asked
		// for would have arrived. UDT backs off by another round trip each time, which leaves a
		// live packet only a couple of chances before playout.
		//
		// Each run of consecutive losses costs one entry, or two as a range, and a run that
		// doesn't fit waits whole for a later NAK, as libsrt's does; only the losses sent count
		// as fed back.
		let mut ranges = Vec::new();
		let mut entries = 0;
		for (&first, loss) in &mut self.lost {
			if !loss.ready_for_feedback(now, rtt_mean) {
				continue;
			}
			entries += if loss.end - first == 1 { 1 } else { 2 };
			if entries > capacity {
				break;
			}
			loss.feedback_time = now;
			ranges.push(first..loss.end);
		}
		CompressedLossList::try_from_ranges(ranges)
	}

	/// Returns how many packets were actually dropped
	pub(super) fn drop_packets(&mut self, range: Range<SeqNumber>) -> usize {
		let span = range.end - range.start;
		if span == 0 || span > SeqNumber::MAX_DIFF {
			return 0;
		}
		// Intersect one forward interval with the buffer in a common coordinate system.
		let offset = range.start - self.start;
		let start = if offset >= SeqNumber::MAX_DIFF {
			i64::from(offset) - i64::from(SeqNumber::MAX)
		} else {
			i64::from(offset)
		};
		let clamp = |offset: i64| self.start + offset.clamp(0, self.len() as i64) as u32;
		let count = self.take_losses(clamp(start)..clamp(start + i64::from(span)));
		if count > 0 {
			self.permanent_drops += count as u64;
			self.discard_abandoned_prefix();
		}
		count
	}

	/// Stop waiting for the losses in `range`, a part of the window, and return how many there were.
	fn take_losses(&mut self, range: Range<SeqNumber>) -> usize {
		let mut count = 0;
		// Going backwards, the run that starts before the range is the last one to reach into it.
		while let Some((&first, loss)) = self.lost.range(..range.end).next_back()
			&& loss.end > range.start
		{
			let loss = loss.clone();
			self.lost.remove(&first);
			if loss.end > range.end {
				self.lost.insert(range.end, loss.clone());
			}
			count += (loss.end.min(range.end) - first.max(range.start)) as usize;
			if first < range.start {
				let end = range.start;
				self.lost.insert(first, Loss { end, ..loss });
			}
		}
		count
	}

	// Skip messages broken by a dropped packet or, without expiry, by invalid framing.
	fn discard_abandoned_prefix(&mut self) {
		// The packets at the front that may yet make a whole message.
		let mut count = 0;
		loop {
			let next = self.start + count as u32;
			let received = self.received.get(count);
			match received.filter(|data| data.seq_number == next) {
				Some(data)
					if (self.discarding_fragments || !self.too_late_packet_drop)
						&& !Self::valid_fragment(&self.received[0], count, data) =>
				{
					// Drop an orphan at the head. Otherwise retry this packet as a possible FIRST.
					self.discard_before(if count == 0 { next + 1 } else { next });
					count = 0;
				}
				Some(data) => {
					self.discarding_fragments = false;
					if data.message_loc.contains(PacketLocation::LAST) {
						return;
					}
					count += 1;
				}
				None if next == self.end || self.lost.contains_key(&next) => return,
				None => {
					self.discarding_fragments = true;
					let received = received.map(|data| data.seq_number);
					let lost = self.lost.range(next..).next().map(|(first, _)| *first);
					self.discard_before(received.into_iter().chain(lost).min().unwrap_or(self.end));
					count = 0;
				}
			}
		}
	}

	pub(super) fn next_message_release_time(&self) -> Option<Instant> {
		let first = self.received.front()?;
		let delay = if first.seq_number == self.start && self.message_packet_count_at(0).is_some() {
			self.tsbpd_latency
		} else if self.too_late_packet_drop {
			self.tsbpd_latency.saturating_add(self.tsbpd_tolerance)
		} else {
			return None;
		};
		Some(self.remote_clock.deadline(first.timestamp, delay))
	}

	fn recover_data(&mut self, data: DataPacket) -> Result<DataPacketAction, DataPacketError> {
		let seq_number = data.seq_number;
		if self.take_losses(seq_number..seq_number + 1) == 0 {
			return Err(DataPacketError::DiscardedDuplicate { seq_number });
		}
		let index = self.position(seq_number).unwrap_or_else(|index| index);
		self.received.insert(index, data);
		Ok(DataPacketAction::Received {
			lrsn: self.next_ack_dsn(),
			recovered: true,
		})
	}

	/// Adds the packet at `end`.
	fn append_data(&mut self, data: DataPacket) {
		self.received.push_back(data);
		self.end += 1;
	}

	fn valid_fragment(first: &DataPacket, index: usize, data: &DataPacket) -> bool {
		data.message_loc.contains(PacketLocation::FIRST) == (index == 0) && data.message_number == first.message_number
	}

	/// How many packets the message starting at `received[start]` takes, if they all arrived.
	fn message_packet_count_at(&self, start: usize) -> Option<usize> {
		let first = self.received.get(start)?;
		for (index, data) in self.received.range(start..).enumerate() {
			if data.seq_number != first.seq_number + index as u32 || !Self::valid_fragment(first, index, data) {
				return None;
			}
			if data.message_loc.contains(PacketLocation::LAST) {
				return Some(index + 1);
			}
		}
		None
	}

	fn drop_too_late_packets(&mut self, now: Instant) -> Result<Option<(Instant, Bytes)>, MessageError> {
		if !self.too_late_packet_drop {
			return Ok(None);
		}
		let mut first_ts = None;
		let begin_packet = self.start;
		let mut end_packet = begin_packet;
		for (index, data) in self.received.iter().enumerate() {
			if now
				< self
					.remote_clock
					.deadline(data.timestamp, self.tsbpd_latency.saturating_add(self.tsbpd_tolerance))
			{
				break;
			}
			first_ts.get_or_insert(data.timestamp);
			if self.message_packet_count_at(index).is_some() {
				// Its missing predecessors can expire; this message is ready to deliver.
				end_packet = data.seq_number;
				break;
			}
			end_packet = data.seq_number + 1;
		}

		let Some(first_ts) = first_ts.filter(|_| end_packet != begin_packet) else {
			return Ok(None);
		};
		self.discard_before(end_packet);

		Err(MessageError {
			delay: TimeSpan::from_interval(self.remote_clock.deadline(first_ts, self.tsbpd_latency), now),
			too_late_packets: begin_packet..end_packet,
		})
	}

	/// Move `start` to `end`, dropping whatever is left before it.
	fn discard_before(&mut self, end: SeqNumber) {
		let mut count = self.take_losses(self.start..end);
		while let Some(first) = self.received.front()
			&& first.seq_number < end
		{
			self.received.pop_front();
			count += 1;
		}
		self.permanent_drops += count as u64;
		self.start = end;
	}

	pub(super) fn rx_acknowledged_time(&self) -> Duration {
		let last = self.position(self.start.max(self.next_ack_dsn() - 1));
		if let (Some(s), Some(e)) = (
			self.received.front().filter(|s| s.seq_number == self.start),
			last.ok().and_then(|index| self.received.get(index)),
		) {
			Duration::from_micros(u64::try_from((e.timestamp - s.timestamp).as_micros()).unwrap_or(0))
		} else {
			Duration::from_micros(0)
		}
	}
}

#[cfg(test)]
mod test;
