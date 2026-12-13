use std::{
	cmp::{Reverse, max},
	collections::{BTreeSet, VecDeque},
	convert::TryFrom,
	ops::Range,
	time::Duration,
};

use keyed_priority_queue::KeyedPriorityQueue;

use crate::{
	Instant,
	connection::ConnectionSettings,
	options::{ByteCount, PacketCount},
	packet::*,
	protocol::{
		encryption::Encryption,
		time::{Rtt, TimeBase, Timers},
	},
	settings::CipherSettings,
};

#[derive(Debug)]
pub(super) struct SendBuffer {
	pub(super) encryption: Encryption,
	/// Maps the driver's clock to packet timestamps.
	time_base: TimeBase,
	/// Each packet's place in the stream, which unlike its sequence number never wraps: the
	/// loss list and retransmission timers order by it.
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
	next_full_ack: FullAckSeqNumber,
	// 1) Sender's Loss List: The sender's loss list is used to store the
	//    sequence numbers of the lost packets fed back by the receiver
	//    through NAK packets or inserted in a timeout event. The numbers
	//    are stored in increasing order.
	//
	// Kept as ordinals, which order transitively where sequence numbers only order within
	// half their space.
	lost_list: BTreeSet<u64>,
	rtt: Rtt,
	/// Each sent packet's retransmission deadline on the driver's clock, by ordinal.
	rto_queue: KeyedPriorityQueue<u64, Reverse<(Instant, u64)>>,
}

#[derive(Debug)]
struct SendBufferEntry {
	ordinal: u64,
	packet: DataPacket,
	// this is transmit count, including the one that may be lost
	// ie, the first time a packet is sent, this is one
	transmit_count: i32,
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
			next_full_ack: FullAckSeqNumber::INITIAL,
			lost_list: BTreeSet::new(),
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
			rto_queue: Default::default(),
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
		});

		result
	}

	pub(super) fn is_flushed(&self) -> bool {
		self.lost_list.is_empty() && self.buffer.is_empty()
	}

	/// Whether the pacing timer has work at `now`: a lost packet, a new one the flow window
	/// lets out, a retransmission timeout that has passed, or the closing retry of the last
	/// packet before the sender's drain `deadline`. Behind a full window only an ACK or a
	/// retransmission timeout changes anything; [`next_rto`](Self::next_rto) wakes for the latter.
	pub(super) fn has_packets_to_send(&self, now: Instant, deadline: Option<Instant>) -> bool {
		!self.lost_list.is_empty()
			|| (self.get(self.next_send).is_some() && !self.flow_window_exceeded())
			|| self.next_rto().is_some_and(|rto| rto <= now)
			|| deadline.is_some_and(|deadline| self.tail_retry(deadline).is_some())
	}

	/// The earliest retransmission timeout.
	pub(super) fn next_rto(&self) -> Option<Instant> {
		self.rto_queue.peek().map(|(_, Reverse((rto, _)))| *rto)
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

	pub(super) fn update_largest_acked_seq_number(
		&mut self,
		ack_number: SeqNumber,
		full_ack: Option<FullAckSeqNumber>,
		rtt: Option<Rtt>,
	) -> Result<(), AckError> {
		use AckError::*;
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

		// Popping a packet takes it off the loss list and its retransmission timer.
		for _ in 0..ack_number - first {
			self.pop_front();
		}

		Ok(())
	}

	/// Add the NAK's losses that are in the buffer to the loss list, classifying every
	/// range it names.
	///
	/// Works range by range, so a peer naming a huge range costs no more than one the size of
	/// the send buffer.
	pub(super) fn add_to_loss_list(
		&mut self,
		nak: CompressedLossList,
	) -> impl Iterator<Item = (Loss, Range<SeqNumber>)> {
		use Loss::*;
		// Modular sequence numbers only order transitively within half the space, and a peer's
		// range can span that. So place everything by its offset from `base`, half the space
		// before `next_send`: [base, front) was acknowledged or dropped, [front, next_send) is
		// buffered, and the half from `next_send` on was never sent.
		const HALF: u64 = SeqNumber::MAX_DIFF as u64;
		let window = u64::from(self.front_packet().map_or(0, |front| self.next_send - front));
		let base = self.next_send - SeqNumber::MAX_DIFF;
		let segments = [
			(Dropped, 0, HALF - window),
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
					self.lost_list.extend((lo - skip..hi - skip).map(|index| front + index));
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

	pub(super) fn next_snd_actions(
		&mut self,
		now: Instant,
		packets_to_send: u32,
		closing: Option<Instant>,
	) -> impl Iterator<Item = SenderAction> + '_ {
		SenderAlgorithmIterator::new(self, now, packets_to_send, closing)
	}

	fn send_next_packet(&mut self, now: Instant) -> Option<SenderAction> {
		let front = self.buffer.front()?;
		let oldest = front.packet.encryption;
		let index = (self.next_send - front.packet.seq_number) as usize;
		let entry = self.buffer.get_mut(index)?;
		let announcement = match self.encryption.encrypt(&mut entry.packet, entry.ordinal, oldest) {
			Ok(km) => km,
			Err(_) => return Some(SenderAction::Close),
		};
		let packet = self.send_packet(now, index).expect("entry is buffered");
		self.next_send += 1;
		Some(SenderAction::Send(packet, announcement))
	}

	fn send_next_lost_packet(&mut self, now: Instant) -> Option<DataPacket> {
		let ordinal = self.pop_lost_list()?;
		let index = self.index_of(ordinal).expect("lost packets are buffered");
		self.send_packet(now, index)
	}

	fn send_next_rto_packet(&mut self, now: Instant) -> Option<DataPacket> {
		let (&ordinal, _) = self.rto_queue.peek().filter(|(_, Reverse((rto, _)))| *rto <= now)?;
		let index = self
			.index_of(ordinal)
			.expect("retransmission timers are for buffered packets");
		self.send_packet(now, index)
	}

	/// The buffer index of the packet at `ordinal`, if it is buffered.
	fn index_of(&self, ordinal: u64) -> Option<usize> {
		let index = usize::try_from(ordinal.checked_sub(self.buffer.front()?.ordinal)?).ok()?;
		(index < self.buffer.len()).then_some(index)
	}

	// All packets that are sent go through this function
	// It records transmit count and sets the per entry RTO timer
	fn send_packet(&mut self, now: Instant, index: usize) -> Option<DataPacket> {
		let entry = self.buffer.get_mut(index)?;

		// RTT + 4 * RTTVar + 2 * SYN, then each retransmission backs off by another multiple.
		let base = self
			.rtt
			.mean_as_duration()
			.saturating_add(self.rtt.variance_as_duration().saturating_mul(4))
			.saturating_add(2 * Timers::SYN);
		let rto = match u32::try_from(entry.transmit_count) {
			Ok(0) | Err(_) => base,
			Ok(count) => base.saturating_mul(count).saturating_add(Timers::SYN),
		};
		let _ = self
			.rto_queue
			.push(entry.ordinal, Reverse((now.saturating_add(rto), entry.ordinal)));

		// clone packet first, then update retransmitted flag
		// this way, only the first will have it as false
		let packet = entry.packet.clone();
		entry.packet.retransmitted = true;
		entry.transmit_count = entry.transmit_count.saturating_add(1);

		Some(packet)
	}

	/// Drop the packets too late to deliver, with their wire bytes.
	fn drop_too_late_packets(&mut self, now: Instant) -> Option<(Range<SeqNumber>, ByteCount)> {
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
		let tail = self.buffer.back().filter(|entry| entry.transmit_count == 1)?;
		let Reverse((rto, _)) = self.rto_queue.get_priority(&tail.ordinal)?;
		(*rto > deadline).then_some(self.buffer.len() - 1)
	}

	fn retry_tail(&mut self, now: Instant, deadline: Instant) -> Option<DataPacket> {
		let index = self.tail_retry(deadline)?;
		self.send_packet(now, index)
	}

	fn flow_window_exceeded(&self) -> bool {
		let in_flight = self.number_of_unacked_packets();
		// With nothing in flight the peer needs a new packet to advertise fresh credit.
		in_flight >= self.flow_window_size
			|| (in_flight > 0 && self.credit_limit.is_some_and(|limit| self.next_send >= limit))
	}

	fn number_of_unacked_packets(&self) -> usize {
		self.buffer.front().map_or(0, |e| self.next_send - e.packet.seq_number) as usize
	}

	fn pop_lost_list(&mut self) -> Option<u64> {
		self.lost_list.pop_first()
	}

	fn pop_front(&mut self) -> Option<SendBufferEntry> {
		let entry = self.buffer.pop_front()?;
		let seq = entry.packet.seq_number;
		self.rto_queue.remove(&entry.ordinal);
		self.lost_list.remove(&entry.ordinal);
		self.buffer_len_bytes -= entry.packet.wire_size();
		if self.next_send == seq {
			self.next_send += 1;
		}
		Some(entry)
	}

	fn get(&self, seq: SeqNumber) -> Option<&SendBufferEntry> {
		self.buffer.get((seq - self.front_packet()?) as usize)
	}

	fn front_packet(&self) -> Option<SeqNumber> {
		self.buffer.front().map(|p| p.packet.seq_number)
	}

	/// Panics if the buffer outgrows its capacity, or its loss list or retransmission timers
	/// name a packet it no longer holds.
	#[cfg(any(test, feature = "fuzz"))]
	pub(super) fn assert_bounded(&self) {
		assert!(
			self.buffer.len() <= self.max_buffer_size,
			"{} packets buffered",
			self.buffer.len()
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
		for ordinal in self
			.lost_list
			.iter()
			.copied()
			.chain(self.rto_queue.iter().map(|(ordinal, _)| *ordinal))
		{
			assert!(
				self.index_of(ordinal)
					.is_some_and(|index| index < self.number_of_unacked_packets()),
				"packet {ordinal} is lost or awaiting retransmission but not buffered and sent"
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SenderAction {
	Send(DataPacket, Option<KeyingMaterialMessage>),
	Close,
	// Retransmission from RTO
	RetransmitRto(DataPacket),
	// Retransmission from NAK
	RetransmitNak(DataPacket),
	/// Packets dropped as too late to deliver, and their wire bytes.
	Drop(Range<SeqNumber>, ByteCount),
	WaitForInput,
	/// The flow window is full.
	WaitForAck,
}

pub(super) struct SenderAlgorithmIterator<'a> {
	buffer: &'a mut SendBuffer,
	now: Instant,
	/// The sender's drain deadline, once the data stream ended: no later packet will reveal a
	/// lost last one to the peer.
	closing: Option<Instant>,
	packets_to_send: u32,
	attempt_16n_packet: bool,
}

impl<'a> SenderAlgorithmIterator<'a> {
	pub(super) fn new(
		buffer: &'a mut SendBuffer,
		now: Instant,
		packets_to_send: u32,
		closing: Option<Instant>,
	) -> Self {
		Self {
			buffer,
			now,
			closing,
			packets_to_send,
			attempt_16n_packet: false,
		}
	}

	fn retransmit_nak(&mut self, p: DataPacket) -> Option<SenderAction> {
		self.packets_to_send = self.packets_to_send.saturating_sub(1);
		Some(SenderAction::RetransmitNak(p))
	}

	fn retransmit_rto(&mut self, p: DataPacket) -> Option<SenderAction> {
		self.packets_to_send = self.packets_to_send.saturating_sub(1);
		Some(SenderAction::RetransmitRto(p))
	}

	fn wait_for_input(&mut self) -> Option<SenderAction> {
		self.packets_to_send = 0;
		Some(SenderAction::WaitForInput)
	}

	fn wait_for_ack(&mut self) -> Option<SenderAction> {
		self.packets_to_send = 0;
		Some(SenderAction::WaitForAck)
	}
}

impl<'a> Iterator for SenderAlgorithmIterator<'a> {
	type Item = SenderAction;

	fn next(&mut self) -> Option<Self::Item> {
		if self.attempt_16n_packet {
			self.attempt_16n_packet = false;
			if self.buffer.next_send % 16 == 1
				&& !self.buffer.flow_window_exceeded()
				&& let Some(action) = self.buffer.send_next_packet(self.now)
			{
				self.packets_to_send = self.packets_to_send.saturating_sub(1);
				return Some(action);
			}
		}

		// respect congestion control
		if self.packets_to_send == 0 {
			return None;
		}

		// NOTE: 2) before 1) so we drop loss list packets if they are too late
		//
		//   2) In messaging mode, if the packets have been in the loss list for a
		//      time more than the application specified TTL, send a message drop
		//      request and remove all related packets from the loss list. Go to
		//      1).
		if let Some((range, bytes)) = self.buffer.drop_too_late_packets(self.now) {
			Some(SenderAction::Drop(range, bytes))
		}
		//   1) If the sender's loss list is not empty, retransmit the first
		//      packet in the list and remove it from the list. Go to 5).
		//
		// NOTE: the reference implementation doesn't jump to 5), so we don't either
		else if let Some(p) = self.buffer.send_next_lost_packet(self.now) {
			self.retransmit_nak(p)
		} else if let Some(p) = self.buffer.send_next_rto_packet(self.now) {
			self.retransmit_rto(p)
		} else if let Some(p) = self
			.closing
			.and_then(|deadline| self.buffer.retry_tail(self.now, deadline))
		{
			self.retransmit_rto(p)
		}
		//   4)
		//        a. If the number of unacknowledged packets exceeds the
		//           flow/congestion window size, wait until an ACK comes. Go to
		//           1).
		else if self.buffer.flow_window_exceeded() {
			self.wait_for_ack()
		} else if let Some(p) = self.buffer.send_next_packet(self.now) {
			//        b. Pack a new data packet and send it out.
			//   5) If the sequence number of the current packet is 16n, where n is an
			//      integer, go to 2).
			//
			//      NOTE: to get the closest timing, we ignore congestion control
			//      and send the 16th packet immediately, instead of proceeding to step 2
			self.attempt_16n_packet = true;

			self.packets_to_send -= 1;
			Some(p)
		} else {
			// NOTE: we wait the same amount regardless if we are waiting for packets or data
			//
			//   3) Wait until there is application data to be sent.
			//
			//   6) Wait (SND - t) time, where SND is the inter-packet interval
			//      updated by congestion control and t is the total time used by step
			//      1 to step 5. Go to 1).

			// NOTE: because this sender algorithm iterator code only runs when SND is triggered,
			// exiting the SND event handler will satisfy 6), though we'll update SND as well to
			// ensure congestion control is respected.
			self.wait_for_input()
		}
	}
}

#[cfg(test)]
mod test {
	use super::*;

	use std::time::Duration;

	use crate::Instant;

	use assert_matches::assert_matches;
	use bytes::Bytes;

	use crate::options::{PacketCount, PacketSize};

	const MILLIS: Duration = Duration::from_millis(1);
	const TSBPD: Duration = Duration::from_secs(2);

	fn at(elapsed: Duration) -> Instant {
		Instant::from_elapsed(elapsed)
	}

	fn new_settings() -> ConnectionSettings {
		ConnectionSettings {
			remote: ([127, 0, 0, 1], 2223).into(),
			remote_sockid: SocketId(2),
			local_sockid: SocketId(2),
			peer_last_seen: Instant::ZERO,
			peer_too_late_packet_drop: true,
			socket_start_time: Instant::ZERO,
			rtt: Duration::default(),
			init_seq_num: SeqNumber::new_truncate(0),
			max_payload_size: PacketSize(1316),
			max_recv_payload_size: PacketSize(1456),
			max_flow_size: PacketCount(8192),
			send_tsbpd_latency: TSBPD,
			recv_tsbpd_latency: TSBPD,
			stream_id: None,
			bandwidth: Default::default(),
			recv_buffer_size: PacketCount(8196),
			send_buffer_size: PacketCount(8196),
			statistics_interval: Duration::from_secs(10),
			peer_idle_timeout: Duration::from_secs(5),
			too_late_packet_drop: true,
		}
	}

	fn test_data_packet(n: u32, retransmitted: bool) -> DataPacket {
		DataPacket {
			seq_number: SeqNumber(n),
			message_loc: PacketLocation::ONLY,
			in_order_delivery: false,
			encryption: DataEncryption::None,
			message_number: MsgNumber(n / 2),
			timestamp: TimeStamp::MIN + n * MILLIS,
			dest_sockid: SocketId(2),
			payload: Bytes::new(),
			retransmitted,
		}
	}

	/// The wire bytes of `count` test packets.
	fn wire(count: u64) -> ByteCount {
		ByteCount(count * test_data_packet(0, false).wire_size() as u64)
	}

	fn send_data_packet(n: u32) -> SenderAction {
		SenderAction::Send(test_data_packet(n, false), None)
	}

	fn nak_retransmit_packet(n: u32) -> SenderAction {
		SenderAction::RetransmitNak(test_data_packet(n, true))
	}

	#[test]
	fn queued_plaintext_rotates_at_send_and_retains_retransmittable_keys() {
		use crate::{protocol::encryption::Decryption, settings::*};
		let key_settings = KeySettings {
			passphrase: Passphrase::try_from("window test".to_owned()).unwrap(),
			key_size: KeySize::AES128,
			direction: MediaDirection::Send,
		};
		let cipher = CipherSettings::new_random(
			&key_settings,
			&KeyMaterialRefreshSettings::new(4, 2).unwrap(),
			&mut crate::rng::test_rng(),
		);
		let mut receiver = Decryption::new(Some(cipher.peer(&key_settings)));
		let mut buffer = SendBuffer::new(&new_settings(), Some(cipher));
		let ts = Instant::ZERO;
		let payload = Bytes::from_static(b"rotate while retained");
		for n in 0..12 {
			buffer
				.push_data(DataPacket {
					payload: payload.clone(),
					..test_data_packet(n, false)
				})
				.unwrap();
		}
		let mut first = None;
		let mut announced = Vec::new();
		let mut last = None;
		for n in 0..12 {
			if n == 10 {
				let losses = [SeqNumber(0)].iter().collect();
				assert_eq!(buffer.add_to_loss_list(losses).count(), 1);
				let mut retry = buffer.send_next_lost_packet(ts).unwrap();
				assert_eq!(Some(&retry.payload), first.as_ref());
				receiver.decrypt(&mut retry).unwrap();
				assert_eq!(retry.payload, payload);
				buffer
					.update_largest_acked_seq_number(SeqNumber(10), None, None)
					.unwrap();
			}
			let Some(SenderAction::Send(mut packet, km)) = buffer.send_next_packet(ts) else {
				panic!("first transmission");
			};
			if n == 0 {
				first = Some(packet.payload.clone());
			}
			assert_eq!(km.is_some(), n == 2 || n == 10);
			if let Some(km) = km {
				announced.push(km.clone());
				let echo = receiver.refresh_key_material(km).unwrap();
				buffer.encryption.handle_key_refresh_response(echo).unwrap();
			}
			assert_eq!(
				packet.encryption,
				if (4..=10).contains(&n) {
					DataEncryption::Odd
				} else {
					DataEncryption::Even
				}
			);
			last = Some(packet.clone());
			receiver.decrypt(&mut packet).unwrap();
			assert_eq!(packet.payload, payload);
		}

		// A late copy of the first refresh is acknowledged, but keeps the newer keys.
		let km = announced.swap_remove(0);
		assert_eq!(receiver.refresh_key_material(km.clone()), Ok(km));
		let mut last = last.unwrap();
		receiver.decrypt(&mut last).unwrap();
		assert_eq!(last.payload, payload);
	}

	#[test]
	fn eviction_removes_retransmissions_and_bytes() {
		let settings = ConnectionSettings {
			send_buffer_size: PacketCount(1),
			..new_settings()
		};
		let mut buffer = SendBuffer::new(&settings, None);
		let first = test_data_packet(0, false);
		let next = test_data_packet(1, false);
		buffer.push_data(first).unwrap();
		buffer.send_next_packet(Instant::ZERO).unwrap();
		assert!(buffer.push_data(next.clone()).is_err());
		assert_eq!(buffer.len_bytes(), next.wire_size());
		buffer.send_next_packet(Instant::ZERO).unwrap();
		assert_eq!(
			buffer.send_next_rto_packet(at(TSBPD)).unwrap().seq_number,
			next.seq_number
		);
		assert!(buffer.drop_too_late_packets(at(2 * TSBPD)).is_some());
		assert!(buffer.rto_queue.is_empty());
		assert_eq!(buffer.len_bytes(), 0);
	}

	#[test]
	fn send_packets() {
		use SenderAction::*;
		let start = Instant::ZERO;
		let mut buffer = SendBuffer::new(&new_settings(), None);
		for n in 0..=16u32 {
			let _ = buffer.push_data(test_data_packet(n, false));
		}

		assert_eq!(
			buffer.next_snd_actions(start, 1, None).collect::<Vec<_>>(),
			vec![send_data_packet(0), send_data_packet(1)]
		);
		for n in 2..=16 {
			assert_eq!(
				buffer.next_snd_actions(start, 1, None).collect::<Vec<_>>(),
				vec![send_data_packet(n)]
			);
		}
		assert_eq!(
			buffer.next_snd_actions(start, 1, None).collect::<Vec<_>>(),
			vec![WaitForInput]
		);

		assert!(!buffer.has_packets_to_send(Instant::ZERO, None));
		assert!(!buffer.is_flushed());
	}

	#[test]
	fn nak_retransmit() {
		use SenderAction::*;
		let start = Instant::ZERO;
		let mut buffer = SendBuffer::new(&new_settings(), None);

		for n in 0..=13 {
			let _ = buffer.push_data(test_data_packet(n, false));
		}

		let actions = buffer
			.next_snd_actions(start, 14, None)
			.filter(|a| !matches!(a, &Send(..)))
			.collect::<Vec<_>>();
		assert_eq!(actions, vec![]);
		assert!(!buffer.has_packets_to_send(Instant::ZERO, None));

		// simulate NAKs with overlapping nad out of order sequence numbers
		let _ = buffer
			.add_to_loss_list([SeqNumber(11), SeqNumber(13)].iter().collect())
			.count();
		let _ = buffer
			.add_to_loss_list([SeqNumber(7), SeqNumber(12)].iter().collect())
			.count();
		assert!(buffer.has_packets_to_send(Instant::ZERO, None));

		// retransmit lost packets
		// prioritize the oldest packets: retransmit in order of ascending sequence number
		let actions = buffer.next_snd_actions(start, 2, None).collect::<Vec<_>>();
		assert_eq!(actions, vec![nak_retransmit_packet(7), nak_retransmit_packet(11),]);
		assert!(buffer.has_packets_to_send(Instant::ZERO, None));

		// when there are no packets left to retransmit, wait for more data
		let actions = buffer.next_snd_actions(start, 3, None).collect::<Vec<_>>();
		assert_eq!(
			actions,
			vec![nak_retransmit_packet(12), nak_retransmit_packet(13), WaitForInput,]
		);
		assert!(!buffer.has_packets_to_send(Instant::ZERO, None));
	}

	#[test]
	fn rto_retransmit() {
		use SenderAction::*;
		let start = Instant::ZERO;
		let mut buffer = SendBuffer::new(&new_settings(), None);

		for n in 0..=2 {
			let _ = buffer.push_data(test_data_packet(n, false));
		}

		assert_eq!(buffer.next_snd_actions(start, 3, None).count(), 3);

		assert_eq!(
			buffer.next_snd_actions(start, 3, None).collect::<Vec<_>>(),
			vec![WaitForInput]
		);

		let now = at(Duration::from_secs(1));

		let actions = buffer.next_snd_actions(now, 3, None).collect::<Vec<_>>();
		assert_eq!(
			actions,
			vec![
				RetransmitRto(test_data_packet(0, true)),
				RetransmitRto(test_data_packet(1, true)),
				RetransmitRto(test_data_packet(2, true)),
			]
		);
	}

	#[test]
	fn ack() {
		use AckError::*;
		let now = Instant::ZERO;
		let mut buffer = SendBuffer::new(&new_settings(), None);

		for n in 0..=5 {
			let _ = buffer.push_data(test_data_packet(n, false));
		}

		let _ = buffer.next_snd_actions(now, 5, None).count();
		assert_eq!(buffer.update_largest_acked_seq_number(SeqNumber(2), None, None), Ok(()));
		assert_eq!(buffer.len(), 4);
		let full_ack = FullAckSeqNumber::new(1);
		assert_eq!(
			buffer.update_largest_acked_seq_number(SeqNumber(4), full_ack, None),
			Ok(())
		);
		assert_eq!(buffer.len(), 2);

		// ACK with from a Full ACK from the past should be ignored
		assert_eq!(
			buffer.update_largest_acked_seq_number(SeqNumber(5), full_ack, None),
			Err(InvalidFullAck {
				received_full_ack: full_ack.unwrap(),
				next_full_ack: full_ack.unwrap() + 1
			})
		);

		// ACK for packets from the past should be ignored
		assert_eq!(
			buffer.update_largest_acked_seq_number(SeqNumber(1), None, None),
			Err(InvalidAck {
				ack_number: SeqNumber(1),
				first: SeqNumber(4),
				next: SeqNumber(5)
			})
		);

		// ACK for unsent packets should be ignored
		assert_eq!(
			buffer.update_largest_acked_seq_number(SeqNumber(6), None, None),
			Err(InvalidAck {
				ack_number: SeqNumber(6),
				first: SeqNumber(4),
				next: SeqNumber(5)
			})
		);
	}

	#[test]
	fn nak() {
		use Loss::*;
		let now = Instant::ZERO;
		let mut buffer = SendBuffer::new(&new_settings(), None);

		for n in 0..=2 {
			let _ = buffer.push_data(test_data_packet(n, false));
		}

		let _ = buffer.next_snd_actions(now, 3, None).count();
		assert!(!buffer.has_packets_to_send(Instant::ZERO, None));

		let _ = buffer.update_largest_acked_seq_number(SeqNumber(1), None, None);

		let loss = buffer
			.add_to_loss_list(
				[SeqNumber(0), SeqNumber(1), SeqNumber(2), SeqNumber(3)]
					.iter()
					.collect(),
			)
			.collect::<Vec<_>>();
		assert_eq!(
			loss,
			vec![
				(Dropped, SeqNumber(0)..SeqNumber(1)),
				(Added, SeqNumber(1)..SeqNumber(3)),
				(Ignored, SeqNumber(3)..SeqNumber(4)),
			]
		);
		assert!(buffer.has_packets_to_send(Instant::ZERO, None));

		// handle duplicate NAKs gracefully
		let loss = buffer
			.add_to_loss_list([SeqNumber(1), SeqNumber(2)].iter().collect())
			.collect::<Vec<_>>();
		assert_eq!(loss, vec![(Added, SeqNumber(1)..SeqNumber(3)),]);
	}

	#[test]
	fn nak_then_ack() {
		let now = Instant::ZERO;
		let mut buffer = SendBuffer::new(&new_settings(), None);

		for n in 0..=2 {
			let _ = buffer.push_data(test_data_packet(n, false));
		}

		let _ = buffer.next_snd_actions(now, 3, None).count();
		let _ = buffer.add_to_loss_list([SeqNumber(1)].iter().collect()).count();

		// three packets received, one of them was lost but recovered
		assert_eq!(buffer.update_largest_acked_seq_number(SeqNumber(3), None, None), Ok(()));
		assert!(buffer.is_flushed());
	}

	#[test]
	fn loss_ranges_spanning_half_the_space() {
		use Loss::*;
		let mut buffer = SendBuffer::new(&new_settings(), None);
		for n in 0..=4 {
			let _ = buffer.push_data(test_data_packet(n, false));
		}
		let _ = buffer.next_snd_actions(Instant::ZERO, 5, None).count();

		let half = SeqNumber::MAX_DIFF;
		// From inside the buffer to the edge of never sent.
		assert_eq!(
			buffer
				.add_to_loss_list(CompressedLossList::from(SeqNumber(2)..SeqNumber(2 + half)))
				.collect::<Vec<_>>(),
			vec![
				(Added, SeqNumber(2)..SeqNumber(5)),
				(Ignored, SeqNumber(5)..SeqNumber(2 + half))
			]
		);
		assert_eq!(buffer.lost_list.iter().copied().collect::<Vec<_>>(), [2, 3, 4]);
		buffer.lost_list.clear();

		// Its start compares after the buffer's front and its end before the next to send, yet
		// it never touches the buffer.
		let start = SeqNumber(half / 2);
		assert_eq!(
			buffer
				.add_to_loss_list(CompressedLossList::from(start..start + half))
				.collect::<Vec<_>>(),
			vec![
				(Dropped, SeqNumber(half + 5)..start + half),
				(Ignored, start..SeqNumber(half + 5))
			]
		);
		assert!(buffer.lost_list.is_empty());
	}

	#[test]
	fn drop_too_late_packets() {
		use Loss::*;
		use SenderAction::*;
		let mut buffer = SendBuffer::new(&new_settings(), None);
		for n in 0..=4 {
			let _ = buffer.push_data(test_data_packet(n, false));
		}

		// drop queued packets when they are too late
		// send the reset or leave them queued
		let ts_now = at(TSBPD + TSBPD / 4 + 2 * MILLIS);
		let actions = buffer.next_snd_actions(ts_now, 1, None).collect::<Vec<_>>();
		assert_eq!(
			actions,
			vec![Drop(SeqNumber(0)..SeqNumber(2), wire(2)), send_data_packet(2)]
		);
		assert!(buffer.has_packets_to_send(Instant::ZERO, None));

		// drop sent packets too
		let ts_now = ts_now.saturating_add(2 * MILLIS);
		let actions = buffer.next_snd_actions(ts_now, 1, None).collect::<Vec<_>>();
		assert_eq!(
			actions,
			vec![Drop(SeqNumber(2)..SeqNumber(4), wire(2)), send_data_packet(4)]
		);
		assert!(!buffer.has_packets_to_send(Instant::ZERO, None));

		// drop lost packets too
		assert_eq!(
			buffer
				.add_to_loss_list([SeqNumber(4)].iter().collect())
				.collect::<Vec<_>>(),
			vec![(Added, SeqNumber(4)..SeqNumber(5))]
		);
		assert!(buffer.has_packets_to_send(Instant::ZERO, None));
		let ts_now = ts_now.saturating_add(4 * MILLIS);
		let actions = buffer.next_snd_actions(ts_now, 1, None).collect::<Vec<_>>();
		assert_eq!(actions, vec![Drop(SeqNumber(4)..SeqNumber(5), wire(1)), WaitForInput]);
		assert!(!buffer.has_packets_to_send(Instant::ZERO, None));
		assert!(buffer.lost_list.is_empty());
	}

	#[test]
	fn buffer_duration_size() {
		use SenderAction::*;

		let mut buffer = SendBuffer::new(&new_settings(), None);
		assert_eq!(buffer.duration(), Duration::from_micros(0));

		let wire_size = test_data_packet(0, false).wire_size();

		for n in 0..10 {
			let _ = buffer.push_data(test_data_packet(n, false));
			assert_eq!(buffer.duration(), Duration::from_millis(1) * n);
			assert_eq!(buffer.len(), n as usize + 1);
			assert_eq!(buffer.len_bytes(), wire_size * (n as usize + 1));
		}

		for n in 0..9 {
			let actions = buffer.next_snd_actions(at(n * MILLIS), 1, None).collect::<Vec<_>>();
			assert_eq!(actions.len(), if n == 0 { 2 } else { 1 });
			assert!(actions.iter().all(|action| matches!(action, Send(..))));
			assert_eq!(buffer.duration(), Duration::from_millis(9)); // not removed from buffer until ack

			assert_eq!(buffer.len(), 10);
			assert_eq!(buffer.len_bytes(), wire_size * 10);
		}

		for n in 0..10 {
			buffer
				.update_largest_acked_seq_number(SeqNumber(n + 1), None, None)
				.unwrap();

			assert_eq!(buffer.duration(), Duration::from_millis(8u64.saturating_sub(n.into())));
			assert_eq!(buffer.len(), 9 - n as usize);
			assert_eq!(buffer.len_bytes(), wire_size * (9 - n as usize));
		}
	}

	#[test]
	fn flow_window_exceeded() {
		let mut buffer = SendBuffer::new(&new_settings(), None);

		let max_flow_size = new_settings().max_flow_size.0 as u32 + 1;
		for n in 0..max_flow_size {
			assert_eq!(buffer.push_data(test_data_packet(n, false)), Ok(()));
		}

		// if the buffer is full of unsent packets it
		assert!(!buffer.flow_window_exceeded());

		// if the buffer is full of too many packets sent and un-ACKed packets, it will exceed the flow window
		let actions = buffer.next_snd_actions(Instant::ZERO, max_flow_size, None);
		assert_eq!(actions.count(), max_flow_size as usize);
		assert!(buffer.flow_window_exceeded());
		// The unsent packet behind the full window gives the pacing timer nothing to do.
		assert!(buffer.get(buffer.next_send).is_some());
		assert!(!buffer.has_packets_to_send(Instant::ZERO, None));

		// if the sent packets in the buffer are then dropped before they are ACKed, it will no longer exceed the flow window
		let latency = Duration::from_secs(10);
		let action = buffer.next_snd_actions(at(latency), max_flow_size, None);
		assert!(action.count() > 1);
		assert!(!buffer.flow_window_exceeded());
	}

	/// On close, an unacknowledged last packet whose retransmission timeout would miss the
	/// drain deadline is resent once, early, even through a full flow window, and stays buffered.
	#[test]
	fn closing_retries_the_tail_once() {
		let mut buffer = SendBuffer::new(&new_settings(), None);
		for n in 0..2 {
			assert_eq!(buffer.push_data(test_data_packet(n, false)), Ok(()));
		}
		assert_eq!(buffer.next_snd_actions(Instant::ZERO, 2, None).count(), 2);
		// The tail fills the window the peer granted.
		buffer.apply_credit(SeqNumber(0), 1);
		assert!(buffer.flow_window_exceeded());

		// Its timeout falls before a generous deadline, so the normal path retries it.
		let generous = Some(at(Duration::from_millis(500)));
		assert!(!buffer.has_packets_to_send(Instant::ZERO, generous));

		let tight = Some(at(Duration::from_millis(10)));
		assert!(buffer.has_packets_to_send(Instant::ZERO, tight));
		let actions: Vec<_> = buffer.next_snd_actions(Instant::ZERO, 2, tight).collect();
		assert_eq!(actions[0], SenderAction::RetransmitRto(test_data_packet(1, true)));
		assert_eq!(buffer.len(), 2);
		assert!(!buffer.has_packets_to_send(Instant::ZERO, tight), "once");
	}

	/// An ACK's advertised space bounds new sends, never below one packet nor above the
	/// handshake's window.
	#[test]
	fn ack_credit_bounds_the_flow_window() {
		let mut buffer = SendBuffer::new(&new_settings(), None);
		for n in 0..4 {
			assert_eq!(buffer.push_data(test_data_packet(n, false)), Ok(()));
		}
		buffer.apply_credit(SeqNumber(0), 2);
		let sent = buffer
			.next_snd_actions(Instant::ZERO, 4, None)
			.filter(|action| matches!(action, SenderAction::Send(..)))
			.count();
		assert_eq!(sent, 2);
		assert!(!buffer.has_packets_to_send(Instant::ZERO, None));
		// A Lite ACK leaves one packet able to probe after the last outstanding ACK.
		buffer
			.update_largest_acked_seq_number(SeqNumber(2), None, None)
			.unwrap();
		assert!(buffer.has_packets_to_send(Instant::ZERO, None));
		assert_eq!(
			buffer.next_snd_actions(Instant::ZERO, 1, None).next(),
			Some(send_data_packet(2))
		);
		assert!(!buffer.has_packets_to_send(Instant::ZERO, None));
		buffer
			.update_largest_acked_seq_number(SeqNumber(3), None, None)
			.unwrap();
		// No space still lets one packet probe for more.
		buffer.apply_credit(SeqNumber(3), 0);
		assert!(buffer.has_packets_to_send(Instant::ZERO, None));
		buffer.apply_credit(SeqNumber(2), u32::MAX);
		assert_eq!(buffer.credit_limit, Some(SeqNumber(2) + SeqNumber::MAX_DIFF));
	}

	#[test]
	fn ack_credit_survives_evicting_the_unsent_packet() {
		let mut buffer = SendBuffer::new(
			&ConnectionSettings {
				send_buffer_size: PacketCount(2),
				..new_settings()
			},
			None,
		);
		buffer.apply_credit(SeqNumber(0), 1);
		buffer.push_data(test_data_packet(0, false)).unwrap();
		buffer.push_data(test_data_packet(1, false)).unwrap();
		assert!(buffer.push_data(test_data_packet(2, false)).is_err());
		assert!(buffer.has_packets_to_send(Instant::ZERO, None));
		assert_eq!(
			buffer.next_snd_actions(Instant::ZERO, 1, None).next(),
			Some(send_data_packet(1))
		);
		assert!(!buffer.has_packets_to_send(Instant::ZERO, None));
	}

	#[test]
	fn max_send_buffer_size() {
		let mut buffer = SendBuffer::new(&new_settings(), None);

		let send_buffer_size = new_settings().send_buffer_size.0 as u32;
		for n in 0..send_buffer_size {
			assert_eq!(buffer.push_data(test_data_packet(n, false)), Ok(()));
		}

		let expected_dropped_bytes = test_data_packet(0, false).wire_size() as u64;
		let overflow_packet = test_data_packet(send_buffer_size, false);
		assert_eq!(
			buffer.push_data(overflow_packet),
			Err((PacketCount(1), ByteCount(expected_dropped_bytes)))
		);
	}

	#[test]
	fn loss_then_fill_buffer() {
		let now = Instant::ZERO;
		let mut buffer = SendBuffer::new(&new_settings(), None);

		for n in 0..=2 {
			assert_matches!(buffer.push_data(test_data_packet(n, false)), Ok(_));
		}

		let _ = buffer.next_snd_actions(now, 3, None).count();
		let _ = buffer.add_to_loss_list([SeqNumber(1)].iter().collect()).count();

		for n in 3..=8195 {
			assert_matches!(buffer.push_data(test_data_packet(n, false)), Ok(_));
		}
		assert_matches!(buffer.push_data(test_data_packet(8296, false)), Err(_));
		assert_matches!(buffer.push_data(test_data_packet(8297, false)), Err(_));

		buffer.send_next_lost_packet(now);
	}
}
