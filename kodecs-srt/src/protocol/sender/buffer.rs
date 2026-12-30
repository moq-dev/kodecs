use std::{collections::VecDeque, ops::Range};

pub(crate) use crate::api::Loss;
use crate::{
	Instant, api,
	connection::ConnectionSettings,
	packet::*,
	protocol::{
		encryption::Encryption,
		time::{Rtt, TimeBase},
	},
	settings::CipherSettings,
};

/// The packets the peer may still ask for. [`api::Window`] decides what leaves and when.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct SendBuffer {
	pub(crate) encryption: Encryption,
	window: api::Window,
	/// The packets of the window, in its order.
	packets: VecDeque<DataPacket>,
}

impl SendBuffer {
	pub(crate) fn new(settings: &ConnectionSettings, cipher: Option<CipherSettings>) -> Self {
		let limits = api::Limits {
			sequence: settings.init_seq_num.as_raw(),
			packets: settings.send_buffer_size.0 as usize,
			flow: settings.max_flow_size.0 as usize,
			payload: settings.max_payload_size.0,
			latency: settings
				.peer_too_late_packet_drop
				.then(|| api::lifetime(settings.send_tsbpd_latency.as_nanos())),
			idle: settings.peer_idle_timeout.as_nanos(),
		};
		let base = TimeBase::new(settings.socket_start_time);
		Self {
			encryption: Encryption::new(cipher),
			window: api::Window::new(limits, base, Rtt::initial(settings.rtt)),
			packets: VecDeque::new(),
		}
	}

	/// Gives the wire bytes of the packet that a full buffer lets go of for this one.
	pub(crate) fn push_data(&mut self, packet: DataPacket) -> Option<u64> {
		let payload = packet.payload.len().try_into().expect("a packet's payload is small");
		let evicted = match self
			.window
			.push(payload, packet.timestamp.as_micros(), packet.message_number.0)
		{
			api::Push::Queued => None,
			api::Push::Dropped => Some(self.release(1)),
			api::Push::Exhausted => panic!("packet ordinal exhausted"),
		};
		self.packets.push_back(packet);
		evicted
	}

	/// Frees the packets the window let go of, giving their wire bytes.
	fn release(&mut self, count: usize) -> u64 {
		let wire = |packet: DataPacket| packet.wire_size() as u64;
		self.packets.drain(..count).map(wire).sum()
	}

	pub(crate) fn is_flushed(&self) -> bool {
		self.window.is_flushed()
	}

	/// How many packets can leave now, counting only repairs that surely fit the budget.
	pub(crate) fn ready(&self) -> u32 {
		self.window.ready()
	}

	/// The payload bytes that repairs may still take. Only work that fits can wake the sender for
	/// pacing or earn catch-up credit between polls.
	pub(crate) fn set_repair_budget(&mut self, budget: u64) {
		self.window.afford(budget);
	}

	/// When the sender next has something to do, given its drain deadline once `closing`.
	pub(crate) fn wake(&self, pacer: &api::Pacer, now: Instant, closing: Option<Instant>) -> Option<Instant> {
		self.window
			.wake(pacer, now.nanos(), closing.map(Instant::nanos))
			.map(Instant::from_nanos)
	}

	pub(crate) fn peer_received(&mut self) {
		self.window.answered();
	}

	/// The microseconds from the oldest packet to the newest.
	pub(crate) fn duration(&self) -> u32 {
		self.window.duration()
	}

	pub(crate) fn len(&self) -> usize {
		self.window.len()
	}

	pub(crate) fn len_bytes(&self) -> u64 {
		self.window.bytes() + self.window.len() as u64 * Packet::HEADER_SIZE
	}

	/// Limit new packets to the receive space the last accepted ACK advertised.
	pub(crate) fn apply_credit(&mut self, buffer_available: u32) {
		self.window.allow(buffer_available);
	}

	/// The peer's round trip as the latest accepted ACK carried it.
	pub(crate) fn rtt(&self) -> Rtt {
		self.window.rtt()
	}

	pub(crate) fn update_largest_acked_seq_number(
		&mut self,
		ack_number: SeqNumber,
		full_ack: Option<FullAckSeqNumber>,
		rtt: Option<Rtt>,
	) -> Result<(), api::Refused> {
		let count = self
			.window
			.ack(ack_number.as_raw(), full_ack.map(|number| number.0), rtt)?;
		self.release(count);
		Ok(())
	}

	/// Add the NAK's losses that are in the buffer to the loss list, classifying every
	/// range it names.
	pub(crate) fn add_to_loss_list(
		&mut self,
		nak: CompressedLossList,
	) -> impl Iterator<Item = (Loss, Range<SeqNumber>)> {
		let base = SeqNumber::new_truncate(self.window.horizon());
		self.window
			.report(&nak.0)
			.into_iter()
			// Both are within the sequence space of the horizon.
			.map(move |found| (found.loss, base + found.start as u32..base + found.end as u32))
	}

	/// Select and commit at most one datagram.
	pub(crate) fn transmit(&mut self, now: Instant, closing: Option<Instant>, room: usize) -> Action<'_> {
		let choice = self
			.window
			.select(now.nanos(), closing.map(Instant::nanos), room as u64);
		let index = match choice {
			api::Choice::Idle => return Action::Idle,
			api::Choice::Leave => return Action::Leave,
			api::Choice::Repeat(index, _) => {
				self.packets[index].retransmitted = true;
				index
			}
			api::Choice::Fresh(index) => {
				let oldest = self.packets[0].encryption;
				let packet = &mut self.packets[index];
				// An announcement can occupy the driver's last segment. The
				// packet keeps its key selection until the next poll.
				if packet.encryption == DataEncryption::None {
					let ordinal = self.window.front() + index as u64;
					match self.encryption.prepare(packet, ordinal, oldest) {
						Ok(Some(km)) => return Action::Announce(km),
						Ok(None) => {}
						Err(_) => return Action::Close,
					}
				}
				index
			}
		};
		self.window.sent(now.nanos(), choice);
		Action::Data(&self.packets[index], &self.encryption)
	}

	/// Drop the packets too late to deliver, with their wire bytes.
	pub(crate) fn drop_too_late_packets(&mut self, now: Instant) -> Option<(Range<SeqNumber>, u64)> {
		let first = SeqNumber::new_truncate(self.window.first());
		let count = self.window.expire(now.nanos());
		(count > 0).then(|| (first..first + count as u32, self.release(count)))
	}

	/// Panics if the packets and the window disagree.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self) {
		assert_eq!(self.packets.len(), self.window.len());
		assert_eq!(
			self.len_bytes(),
			self.packets.iter().map(|packet| packet.wire_size() as u64).sum::<u64>(),
			"the send buffer miscounts its bytes"
		);
		let first = SeqNumber::new_truncate(self.window.first());
		let mut flight = 0;
		for (index, packet) in self.packets.iter().enumerate() {
			let entry = self.window.packet(index).expect("the window has as many packets");
			assert_eq!(
				packet.seq_number,
				first + index as u32,
				"the send buffer skips a sequence number"
			);
			assert_eq!(entry.payload as usize, packet.payload.len());
			assert_eq!(entry.stamp, packet.timestamp.as_micros());
			assert_eq!(entry.message, packet.message_number.0);
			assert_eq!(packet.retransmitted, entry.count > 1);
			if entry.count > 0 {
				assert_eq!(flight, index, "an unsent packet precedes one that was sent");
				flight += 1;
			}
		}
		assert_eq!(first + flight as u32, SeqNumber::new_truncate(self.window.next()));
		assert!(self.window.losses() <= flight, "an unsent packet is lost");
	}
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Action<'a> {
	Data(&'a DataPacket, &'a Encryption),
	Announce(KeyingMaterialMessage),
	Close,
	Leave,
	Idle,
}

#[cfg(test)]
mod test;
