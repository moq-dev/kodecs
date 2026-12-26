use std::{
	cmp::max,
	collections::{BTreeSet, VecDeque},
	convert::TryFrom,
	ops::Range,
	time::Duration,
};

use crate::{
	Instant,
	connection::ConnectionSettings,
	options::{ByteCount, PacketCount},
	packet::*,
	protocol::{
		encryption::Encryption,
		output::KEEPALIVE,
		time::{Rtt, TimeBase, Timers},
	},
	settings::CipherSettings,
};

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(super) struct SendBuffer {
	pub(super) encryption: Encryption,
	/// Maps the driver's clock to packet timestamps.
	time_base: TimeBase,
	/// Each packet's place in the stream, which unlike its sequence number never wraps: the
	/// loss list orders by it.
	next_ordinal: u64,
	latency_window: Option<Duration>,
	/// The handshake's flow window: the most packets in flight.
	flow_window_size: usize,
	/// The first sequence number the peer's last advertised receive space doesn't cover.
	credit_limit: Option<SeqNumber>,
	buffer: VecDeque<SendBufferEntry>,
	max_buffer_size: usize,
	buffer_len_bytes: usize, // Invariant: buffer_len_bytes = sum of wire sizes of buffer
	next_send: SeqNumber,
	/// The first sequence number the peer hasn't acknowledged. It trails the buffer's front once
	/// packets are dropped, and the peer can still miss only those between the two.
	acked: SeqNumber,
	next_full_ack: FullAckSeqNumber,
	// 1) Sender's Loss List: The sender's loss list is used to store the
	//    sequence numbers of the lost packets fed back by the receiver
	//    through NAK packets or inserted in a timeout event. The numbers
	//    are stored in increasing order.
	//
	// Kept as ordinals, which order transitively where sequence numbers only order within
	// half their space.
	lost_list: BTreeSet<u64>,
	/// Budget-limited repairs wait off the ready list, including interior
	/// packets that have no front/tail timeout of their own.
	deferred: BTreeSet<(Instant, u64)>,
	/// Silence before the first unanswered transmission is ordinary idle time.
	unanswered_since: Option<Instant>,
	probe_after: Option<Instant>,
	rtt: Rtt,
	/// The longest retransmission timeout, whatever RTT the peer reports.
	max_rto: Duration,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct SendBufferEntry {
	ordinal: u64,
	packet: DataPacket,
	// this is transmit count, including the one that may be lost
	// ie, the first time a packet is sent, this is one
	transmit_count: u32,
	/// When it was last sent, once it has been.
	sent: Option<Sent>,
	/// Deadline in the deferred index, if any.
	deferred: Option<Instant>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
struct Sent {
	at: Instant,
	/// The retransmission deadline on the RTT at the time, possibly shortened by a first NAK repair.
	armed: Instant,
}

type DroppedPackets = (PacketCount, ByteCount);
type PushDataResult = Result<(), DroppedPackets>;

impl SendBuffer {
	pub(super) fn new(settings: &ConnectionSettings, cipher: Option<CipherSettings>) -> Self {
		Self {
			encryption: Encryption::new(cipher),
			time_base: TimeBase::new(settings.socket_start_time),
			next_ordinal: 0,
			buffer: VecDeque::new(),
			buffer_len_bytes: 0,
			next_send: settings.init_seq_num,
			acked: settings.init_seq_num,
			next_full_ack: FullAckSeqNumber::INITIAL,
			lost_list: BTreeSet::new(),
			deferred: BTreeSet::new(),
			unanswered_since: None,
			probe_after: None,
			flow_window_size: settings.max_flow_size.0 as usize,
			credit_limit: None,
			max_buffer_size: settings.send_buffer_size.0 as usize,
			latency_window: settings.peer_too_late_packet_drop.then(|| {
				max(
					settings.send_tsbpd_latency + settings.send_tsbpd_latency / 4, // 125% of TSBPD
					Duration::from_secs(1),
				)
			}),
			rtt: Rtt::initial(settings.rtt),
			max_rto: settings.peer_idle_timeout,
		}
	}

	pub(super) fn push_data(&mut self, packet: DataPacket) -> PushDataResult {
		let result = if self.buffer.len() < self.max_buffer_size {
			Ok(())
		} else if let Some(entry) = self.pop_front() {
			Err((PacketCount(1), ByteCount(entry.packet.wire_size() as u64)))
		} else {
			Ok(())
		};

		self.buffer_len_bytes += packet.wire_size();
		let ordinal = self.next_ordinal;
		self.next_ordinal = ordinal.checked_add(1).expect("packet ordinal exhausted");
		self.buffer.push_back(SendBufferEntry {
			ordinal,
			packet,
			transmit_count: 0,
			sent: None,
			deferred: None,
		});

		result
	}

	pub(super) fn is_flushed(&self) -> bool {
		self.lost_list.is_empty() && self.buffer.is_empty()
	}

	/// The ready backlog that can use pacing credit, including NAK repairs.
	pub(super) fn ready(&self) -> u32 {
		self.burst() + self.lost_list.len() as u32
	}

	/// Number of new packets allowed by the current window.
	fn burst(&self) -> u32 {
		let flight = self.number_of_unacked_packets();
		let window = self.flow_window_size.saturating_sub(flight);
		let mut count = (self.buffer.len() - flight).min(window) as u32;
		if let Some(limit) = self.credit_limit {
			count = count.min(if self.next_send < limit {
				limit - self.next_send
			} else {
				u32::from(flight == 0)
			});
		}
		count
	}

	/// Whether the pacing timer has work at `now`: a lost packet, a new one the flow window
	/// lets out, a retransmission timeout or late packet drop that has come due, or the closing
	/// retry of the last packet before the sender's drain `deadline`. Behind a full window only
	/// an ACK or one of those deadlines changes anything; [`next_deadline`](Self::next_deadline)
	/// wakes for the latter.
	pub(super) fn has_packets_to_send(&self, now: Instant, deadline: Option<Instant>) -> bool {
		!self.lost_list.is_empty()
			|| self.burst() != 0
			|| self.next_deadline(now).is_some_and(|due| due <= now)
			|| deadline.is_some_and(|deadline| self.tail_retry(deadline).is_some())
	}

	/// The earliest retransmission timeout or late packet drop, whatever the flow window.
	pub(super) fn next_deadline(&self, now: Instant) -> Option<Instant> {
		let rto = self.next_repair().map(|(rto, _)| rto);
		[rto, self.next_drop(now)].into_iter().flatten().min()
	}

	/// How long after its `count`th transmission a packet is resent: RTT + 4 * RTTVar + 2 * SYN,
	/// and each retransmission backs off by another multiple. The peer reports the RTT, so
	/// however long it claims, a lost packet is resent before the peer could have gone idle.
	fn retransmission_timeout(&self, count: u32) -> Duration {
		self.rto_for(self.rtt, count)
	}

	fn rto_for(&self, rtt: Rtt, count: u32) -> Duration {
		let base = rtt
			.mean_as_duration()
			.saturating_add(rtt.variance_as_duration().saturating_mul(4))
			.saturating_add(2 * Timers::SYN);
		let rto = match count {
			0 | 1 => base,
			count => base.saturating_mul(count - 1).saturating_add(Timers::SYN),
		};
		rto.min(self.max_rto)
	}

	/// When `entry` is resent, once it has been sent: on the RTT it was last sent with or the
	/// current one, whichever is earlier, so a higher RTT reported since never postpones it.
	fn rto_deadline(&self, entry: &SendBufferEntry) -> Option<Instant> {
		if let Some(due) = entry.deferred {
			return Some(due);
		}
		let sent = entry.sent?;
		let current = sent
			.at
			.saturating_add(self.retransmission_timeout(entry.transmit_count));
		Some(sent.armed.min(current))
	}

	/// The earliest retransmission deadline, and the buffer index of the packet it is for.
	///
	/// Only the oldest unacknowledged packet and the last one sent time out. The cumulative ACK
	/// stalls at a gap, so it can't tell whether the packets between them arrived, but the last
	/// one reveals them to the peer, whose NAKs name those that didn't.
	fn next_rto(&self) -> Option<(Instant, usize)> {
		let last = self.number_of_unacked_packets().checked_sub(1)?;
		[0, last]
			.into_iter()
			.filter_map(|index| Some((self.rto_deadline(self.buffer.get(index)?)?, index)))
			.min()
	}

	fn next_repair(&self) -> Option<(Instant, usize)> {
		let deferred = self
			.deferred
			.first()
			.map(|&(due, ordinal)| (due, self.index_of(ordinal).expect("deferred packet buffered")));
		let (due, index) = self.next_rto().into_iter().chain(deferred).min()?;
		Some((self.probe_after.map_or(due, |probe| due.max(probe)), index))
	}

	pub(super) fn peer_received(&mut self) {
		self.unanswered_since = None;
		self.probe_after = None;
	}

	/// When the oldest packet becomes too late to deliver: a microsecond past its latency
	/// window, measured from `now` on the wrapping timestamp clock as the drop itself is.
	fn next_drop(&self, now: Instant) -> Option<Instant> {
		let window = self.latency_window?;
		let front = self.buffer.front()?;
		let remaining = (front.packet.timestamp + window) - self.time_base.timestamp_from(now);
		Some(now + remaining + TimeSpan::from_micros(1))
	}

	pub(super) fn duration(&self) -> Duration {
		match (self.buffer.front(), self.buffer.back()) {
			(Some(f), Some(l)) => {
				Duration::from_micros(u64::try_from((l.packet.timestamp - f.packet.timestamp).as_micros()).unwrap_or(0))
			}
			_ => Duration::from_secs(0),
		}
	}

	pub(super) fn len(&self) -> usize {
		self.buffer.len()
	}

	pub(super) fn len_bytes(&self) -> usize {
		self.buffer_len_bytes
	}

	/// Limit new packets to the receive space an accepted ACK of `ack_number` advertises,
	/// counted from that ACK, so a later Lite ACK can't spend it again. At least one packet
	/// stays allowed, so a peer that acknowledged everything while full hears from us again
	/// once playout frees space, as it never ACKs unprompted.
	pub(super) fn apply_credit(&mut self, ack_number: SeqNumber, buffer_available: u32) {
		let credit = buffer_available.clamp(1, SeqNumber::MAX_DIFF);
		self.credit_limit = Some(ack_number + credit);
	}

	/// The peer's round trip as the latest accepted ACK carried it.
	pub(super) fn rtt(&self) -> &Rtt {
		&self.rtt
	}

	pub(super) fn update_largest_acked_seq_number(
		&mut self,
		ack_number: SeqNumber,
		full_ack: Option<FullAckSeqNumber>,
		rtt: Option<Rtt>,
	) -> Result<(), AckError> {
		use AckError::*;
		// An ACK short of the front still tells which dropped packets the peer has given up on.
		let front = self.front_packet().unwrap_or(self.next_send);
		if ack_number - self.acked <= front - self.acked {
			self.acked = ack_number;
		}
		let first = match self.front_packet() {
			Some(first) => first,
			None if full_ack.is_some() && ack_number == self.next_send => self.next_send,
			None => return Err(SendBufferEmpty),
		};
		let next = self.next_send;
		if ack_number < first || ack_number > next {
			return Err(InvalidAck {
				ack_number,
				first,
				next,
			});
		}

		if let Some(received_full_ack) = full_ack {
			if received_full_ack - self.next_full_ack > (u32::MAX / 2) as usize {
				if first == next && received_full_ack + 1 == self.next_full_ack {
					return Ok(());
				}
				return Err(InvalidFullAck {
					received_full_ack,
					next_full_ack: self.next_full_ack,
				});
			}
			self.next_full_ack = received_full_ack + 1;
		}

		if let Some(rtt) = rtt {
			self.rtt = rtt;
		}

		// Popping a packet takes it off the loss list.
		for _ in 0..ack_number - first {
			self.pop_front();
		}
		self.acked = ack_number;

		Ok(())
	}

	/// Add the NAK's losses that are in the buffer to the loss list, classifying every
	/// range it names.
	///
	/// Works range by range, so a peer naming a huge range costs no more than one the size of
	/// the send buffer. Only packets the peer can still miss
	/// qualify for a drop request. Exclude acknowledged packets and anything before the stream.
	pub(super) fn add_to_loss_list(
		&mut self,
		nak: CompressedLossList,
	) -> impl Iterator<Item = (Loss, Range<SeqNumber>)> {
		use Loss::*;
		// Modular sequence numbers only order transitively within half the space, and a peer's
		// range can span that. So place everything by its offset from `base`, half the space
		// before `next_send`: [base, acked) was acknowledged or precedes the stream, [acked, front)
		// was dropped, [front, next_send) is buffered, and the half from `next_send` on was never
		// sent.
		const HALF: u64 = SeqNumber::MAX_DIFF as u64;
		let window = u64::from(self.front_packet().map_or(0, |front| self.next_send - front));
		let unacked = u64::from(self.next_send - self.acked).min(HALF);
		let base = self.next_send - SeqNumber::MAX_DIFF;
		let segments = [
			(Ignored, 0, HALF - unacked),
			(Dropped, HALF - unacked, HALF - window),
			(Added, HALF - window, HALF),
			(Ignored, HALF, 2 * HALF),
		];

		let mut pieces = Vec::new();
		for (start, last) in nak.iter_ranges() {
			let lo = u64::from(start - base);
			let hi = lo + u64::from(last - start) + 1;
			pieces.push((lo, hi.min(2 * HALF)));
			if hi > 2 * HALF {
				pieces.push((0, hi - 2 * HALF));
			}
		}
		pieces.sort_unstable();
		let mut losses: Vec<(Loss, Range<SeqNumber>)> = Vec::new();
		let mut covered = 0;
		for (lo, hi) in pieces {
			let lo = lo.max(covered);
			if lo >= hi {
				continue;
			}
			covered = hi;
			for (loss, seg_lo, seg_hi) in segments {
				let (lo, hi) = (lo.max(seg_lo), hi.min(seg_hi));
				if lo >= hi {
					continue;
				}
				let range = base + lo as u32..base + hi as u32;
				if loss == Added {
					// Offsets in the buffered segment index the buffer from its front.
					let front = self.buffer.front().map_or(0, |entry| entry.ordinal);
					let skip = HALF - window;
					self.lost_list.extend(
						(lo - skip..hi - skip)
							.filter(|&index| self.buffer[index as usize].deferred.is_none())
							.map(|index| front + index),
					);
				}
				match losses.last_mut() {
					Some((last, last_range)) if *last == loss && last_range.end == range.start => {
						last_range.end = range.end
					}
					_ => losses.push((loss, range)),
				}
			}
		}
		losses.into_iter()
	}

	/// Select and commit at most one datagram. GSO room is a hard stop,
	/// whereas a repair over budget waits off the ready list so fresh
	/// media can use the same pacing credit.
	pub(super) fn transmit(&mut self, now: Instant, closing: Option<Instant>, budget: u64, room: usize) -> Action<'_> {
		loop {
			let (index, nak) = if let Some(&ordinal) = self.lost_list.first() {
				let i = self.index_of(ordinal).expect("lost packet buffered");
				if self.repair_in_flight(now, &self.buffer[i]) {
					self.lost_list.pop_first();
					continue;
				}
				(i, true)
			} else if let Some((_, i)) = self.next_repair().filter(|(due, _)| *due <= now) {
				(i, false)
			} else if let Some(i) = closing.and_then(|deadline| self.tail_retry(deadline)) {
				(i, false)
			} else {
				if self.burst() == 0 {
					return Action::Idle;
				}
				(self.number_of_unacked_packets(), false)
			};

			let Some(entry) = self.buffer.get(index) else {
				return Action::Idle;
			};
			let payload = entry.packet.payload.len();
			let ordinal = entry.ordinal;
			let repair = entry.sent.is_some();
			if payload + Packet::SRT_HEADER_SIZE as usize > room {
				return Action::Leave;
			}
			if repair && payload as u64 > budget {
				let due = now.saturating_add(self.retransmission_timeout(entry.transmit_count));
				self.lost_list.remove(&ordinal);
				if let Some(old) = self.buffer[index].deferred.replace(due) {
					self.deferred.remove(&(old, ordinal));
				}
				self.deferred.insert((due, ordinal));
				continue;
			}
			if repair {
				self.lost_list.remove(&ordinal);
				if let Some(due) = self.buffer[index].deferred.take() {
					self.deferred.remove(&(due, ordinal));
				}
				// Two unanswered RTOs allow an initial repair and its feedback.
				// Then probe at keepalive cadence, even as expiry exposes a
				// different overdue front every packet. Any peer traffic resets it.
				if !nak
					&& self
						.unanswered_since
						.is_some_and(|start| now.saturating_duration_since(start) >= 2 * self.retransmission_timeout(1))
				{
					self.probe_after = Some(now.saturating_add(KEEPALIVE));
				}
			} else {
				let oldest = self.buffer[0].packet.encryption;
				let packet = &mut self.buffer[index].packet;
				// An announcement can occupy the driver's last segment. The
				// prepared ciphertext stays unsent in its original buffer slot.
				if packet.encryption == DataEncryption::None {
					match self.encryption.encrypt(packet, ordinal, oldest) {
						Ok(Some(km)) => return Action::Announce(km),
						Ok(None) => {}
						Err(_) => return Action::Close,
					}
				}
				self.next_send += 1;
			}
			return Action::Data(self.send_packet(now, index, nak));
		}
	}

	/// Whether the peer's report of `entry` left before its last retransmission could have
	/// arrived. A libsrt receiver repeats its loss list about twice per round trip, and libsrt's
	/// sender ignores these reports too, by the same margin for jitter. The peer reports it again
	/// if that retransmission was lost.
	fn repair_in_flight(&self, now: Instant, entry: &SendBufferEntry) -> bool {
		let round_trip = self
			.rtt
			.mean_as_duration()
			.saturating_sub(self.rtt.variance_as_duration().saturating_mul(4));
		entry.transmit_count > 1
			&& entry
				.sent
				.is_some_and(|sent| now.saturating_duration_since(sent.at) < round_trip)
	}

	/// The buffer index of the packet at `ordinal`, if it is buffered.
	fn index_of(&self, ordinal: u64) -> Option<usize> {
		let index = usize::try_from(ordinal.checked_sub(self.buffer.front()?.ordinal)?).ok()?;
		(index < self.buffer.len()).then_some(index)
	}

	// All packets that are sent go through this function
	// It records transmit count and arms the per entry RTO timer
	fn send_packet(&mut self, now: Instant, index: usize, nak_repair: bool) -> &DataPacket {
		self.unanswered_since.get_or_insert(now);
		let count = self.buffer[index].transmit_count.saturating_add(1);
		// A NAK may be the only feedback before playout if this repair is
		// also lost. Use its turnaround to shorten this timer only, without
		// changing the RTT for other packets or later retransmissions.
		let mut timeout = self.retransmission_timeout(count);
		if nak_repair
			&& count == 2
			&& let Some(first) = self.buffer[index].sent
		{
			let feedback = now.saturating_duration_since(first.at);
			timeout = timeout.min(self.rto_for(Rtt::from_sample(feedback), count));
		}
		let armed = now.saturating_add(timeout);
		let entry = &mut self.buffer[index];
		entry.sent = Some(Sent { at: now, armed });
		entry.transmit_count = count;
		entry.packet.retransmitted = count > 1;
		&entry.packet
	}

	/// Drop the packets too late to deliver, with their wire bytes.
	pub(super) fn drop_too_late_packets(&mut self, now: Instant) -> Option<(Range<SeqNumber>, ByteCount)> {
		let latency_window = self.latency_window?;
		let ts_now = self.time_base.timestamp_from(now);
		let front = &self
			.buffer
			.front()
			.filter(|p| ts_now > p.packet.timestamp + latency_window)?
			.packet;

		let first = front.seq_number;
		let mut last = first;
		let mut message = front.message_number;
		for next in self.buffer.iter() {
			if ts_now > next.packet.timestamp + latency_window {
				message = next.packet.message_number;
				last = next.packet.seq_number;
			} else if next.packet.message_number == message {
				last = next.packet.seq_number;
			} else {
				break;
			}
		}

		let drop_range = first..last + 1;

		let mut bytes = 0;
		for _ in 0..=last - first {
			bytes += self.pop_front().map_or(0, |entry| entry.packet.wire_size() as u64);
		}
		Some((drop_range, ByteCount(bytes)))
	}

	/// The last packet, if the data stream ended with it sent once and unacknowledged and its
	/// retransmission timeout falls past the sender's drain `deadline`: with nothing after it,
	/// the peer can't NAK it, so it is resent once, early. It stays buffered until acknowledged
	/// or dropped.
	fn tail_retry(&self, deadline: Instant) -> Option<usize> {
		let tail = self
			.buffer
			.back()
			.filter(|entry| entry.transmit_count == 1 && entry.deferred.is_none())?;
		(self.rto_deadline(tail)? > deadline).then_some(self.buffer.len() - 1)
	}

	fn number_of_unacked_packets(&self) -> usize {
		self.buffer.front().map_or(0, |e| self.next_send - e.packet.seq_number) as usize
	}

	fn pop_front(&mut self) -> Option<SendBufferEntry> {
		let entry = self.buffer.pop_front()?;
		let seq = entry.packet.seq_number;
		self.lost_list.remove(&entry.ordinal);
		if let Some(due) = entry.deferred {
			self.deferred.remove(&(due, entry.ordinal));
		}
		self.buffer_len_bytes -= entry.packet.wire_size();
		if self.next_send == seq {
			self.next_send += 1;
		}
		Some(entry)
	}

	fn front_packet(&self) -> Option<SeqNumber> {
		self.buffer.front().map(|p| p.packet.seq_number)
	}

	/// Panics if the buffer outgrows its capacity, or its loss list names a packet it no longer
	/// holds.
	#[cfg(any(test, feature = "fuzz"))]
	pub(super) fn assert_bounded(&self) {
		assert!(
			self.buffer.len() <= self.max_buffer_size,
			"{} packets buffered",
			self.buffer.len()
		);
		assert!(
			self.next_send - self.acked >= self.front_packet().map_or(0, |front| self.next_send - front),
			"the peer acknowledged {}, which is still buffered",
			self.acked
		);
		let mut bytes = 0;
		for (index, entry) in self.buffer.iter().enumerate() {
			let expected = self.buffer[0].packet.seq_number + index as u32;
			assert_eq!(
				entry.packet.seq_number, expected,
				"the send buffer skips a sequence number"
			);
			bytes += entry.packet.wire_size();
		}
		assert_eq!(bytes, self.buffer_len_bytes, "the send buffer miscounts its bytes");
		for (index, entry) in self.buffer.iter().enumerate() {
			assert_eq!(
				entry.ordinal,
				self.buffer[0].ordinal + index as u64,
				"the send buffer skips an ordinal"
			);
		}
		for (index, entry) in self.buffer.iter().enumerate() {
			assert_eq!(
				entry.sent.is_some(),
				index < self.number_of_unacked_packets(),
				"packet {} disagrees with the next to send",
				entry.ordinal
			);
		}
		assert_eq!(
			self.deferred.len(),
			self.buffer.iter().filter(|entry| entry.deferred.is_some()).count()
		);
		for entry in &self.buffer {
			assert_eq!(entry.transmit_count != 0, entry.sent.is_some());
			assert_eq!(entry.packet.retransmitted, entry.transmit_count > 1);
			if let Some(due) = entry.deferred {
				assert!(entry.sent.is_some() && self.deferred.contains(&(due, entry.ordinal)));
				assert!(!self.lost_list.contains(&entry.ordinal));
			}
		}
		for ordinal in &self.lost_list {
			assert!(
				self.index_of(*ordinal)
					.is_some_and(|index| index < self.number_of_unacked_packets()),
				"packet {ordinal} is lost but not buffered and sent"
			);
		}
	}
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum AckError {
	InvalidFullAck {
		received_full_ack: FullAckSeqNumber,
		next_full_ack: FullAckSeqNumber,
	},
	InvalidAck {
		ack_number: SeqNumber,
		first: SeqNumber,
		next: SeqNumber,
	},
	SendBufferEmpty,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Loss {
	Added,
	Dropped,
	Ignored,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Action<'a> {
	Data(&'a DataPacket),
	Announce(KeyingMaterialMessage),
	Close,
	Leave,
	Idle,
}

#[cfg(test)]
mod test;
