mod buffer;
mod congestion_control;
mod encapsulate;
#[cfg(test)]
mod model;

use std::{convert::TryFrom, time::Duration};

use crate::Instant;

use bytes::Bytes;

use crate::{
	connection::ConnectionSettings,
	options::*,
	packet::*,
	protocol::{
		output::Output,
		time::{DRIFT_DEVIATION_TOLERANCE, TimeBase, Timers},
	},
	settings::CipherSettings,
	statistics::SocketStatistics,
};

pub(crate) use buffer::Action;
use buffer::{Loss, SendBuffer};
use congestion_control::SenderCongestionControl;
use encapsulate::Encapsulation;

#[derive(Debug)]
pub(crate) struct Sender {
	time_base: TimeBase,
	latest_origin: Option<Instant>,
	encapsulation: Encapsulation,
	send_buffer: SendBuffer,
	congestion_control: SenderCongestionControl,
}

impl Sender {
	pub(crate) fn new(settings: &ConnectionSettings, cipher: Option<CipherSettings>) -> Self {
		Self {
			time_base: TimeBase::new(settings.socket_start_time),
			latest_origin: None,
			encapsulation: Encapsulation::new(settings),
			send_buffer: SendBuffer::new(settings, cipher),
			congestion_control: SenderCongestionControl::default(),
		}
	}

	pub(crate) fn is_flushed(&self) -> bool {
		self.send_buffer.is_flushed()
	}

	/// An ACK means delivery, but libsrt discards media still awaiting playout on SHUTDOWN.
	/// Allow for one-way delay and the receiver's clock tolerance.
	pub(crate) fn playout_deadline(&self, latency: Duration) -> Option<Instant> {
		let origin = self.latest_origin?;
		let margin = self.send_buffer.rtt().mean_as_duration() / 2 + DRIFT_DEVIATION_TOLERANCE.as_duration();
		Some(origin.saturating_add(latency).saturating_add(margin))
	}

	pub(crate) fn ready(&self) -> u32 {
		self.send_buffer.ready()
	}

	/// Whether the pacing timer has work at `now`, given the sender's drain `deadline` once
	/// closing.
	pub(crate) fn has_packets_to_send(&self, now: Instant, deadline: Option<Instant>) -> bool {
		self.send_buffer.has_packets_to_send(now, deadline)
	}

	/// The earliest retransmission timeout or late packet drop, which the pacing timer serves
	/// once it passes.
	pub(crate) fn next_deadline(&self, now: Instant) -> Option<Instant> {
		self.send_buffer.next_deadline(now)
	}

	pub(crate) fn initial_period(size: PacketSize) -> Duration {
		SenderCongestionControl::period(size)
	}

	pub(crate) fn peer_received(&mut self) {
		self.send_buffer.peer_received();
	}

	pub(crate) fn transmit(&mut self, now: Instant, closing: Option<Instant>, budget: u64, room: usize) -> Action<'_> {
		self.send_buffer.transmit(now, closing, budget, room)
	}

	pub(crate) fn tx_buffered_time(&self) -> Duration {
		self.send_buffer.duration()
	}

	pub(crate) fn tx_buffered_packets(&self) -> u64 {
		u64::try_from(self.send_buffer.len()).unwrap()
	}

	pub(crate) fn tx_buffered_bytes(&self) -> u64 {
		u64::try_from(self.send_buffer.len_bytes()).unwrap()
	}

	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn stream_keys(&self) -> Option<&crate::protocol::encryption::stream::StreamEncryptionKeys> {
		self.send_buffer.encryption.stream_keys()
	}

	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self) {
		self.send_buffer.assert_bounded();
	}
}

pub(crate) struct SenderContext<'a> {
	timers: &'a mut Timers,
	output: &'a mut Output,
	stats: &'a mut SocketStatistics,
	sender: &'a mut Sender,
}

impl<'a> SenderContext<'a> {
	pub(crate) fn new(
		timers: &'a mut Timers,
		output: &'a mut Output,
		stats: &'a mut SocketStatistics,
		sender: &'a mut Sender,
	) -> Self {
		Self {
			timers,
			output,
			stats,
			sender,
		}
	}

	pub(crate) fn handle_data(&mut self, now: Instant, item: (Instant, Bytes)) {
		let (time, data) = item;
		// Source times can arrive out of order. Compare them before wire timestamp wrapping
		// so a stale message cannot shorten the hold for media already at the peer.
		self.sender.latest_origin = self.sender.latest_origin.max(Some(time));
		let (mut packets, mut bytes) = (0, 0);
		let ts = self.sender.time_base.timestamp_from(time);
		for packet in self.sender.encapsulation.encapsulate(ts, data) {
			packets += 1;
			bytes += packet.payload.len() as u64;
			if let Err((p_count, b_count)) = self.sender.send_buffer.push_data(packet) {
				self.stats.tx_dropped_data += p_count.0;
				self.stats.tx_dropped_bytes += b_count.0;
			}
		}

		let snd_period = self
			.sender
			.congestion_control
			.on_input(now, PacketCount(packets), ByteCount(bytes));
		if let Some(snd_period) = snd_period {
			self.timers.update_snd_period(snd_period)
		}
	}

	/// Stops announcing new keys once the peer acknowledges them; any other response is the
	/// peer's own business and changes nothing.
	pub(crate) fn handle_key_refresh_response(&mut self, keying_material: KeyingMaterialMessage) {
		let _ = self
			.sender
			.send_buffer
			.encryption
			.handle_key_refresh_response(keying_material);
	}

	pub(crate) fn handle_ack_packet(&mut self, now: Instant, ack: Acknowledgement) {
		self.stats.rx_ack += 1;
		if matches!(ack, Acknowledgement::Lite(_)) {
			self.stats.rx_light_ack += 1;
		}

		let full_ack = ack.full_ack_seq_number();
		if self
			.sender
			.send_buffer
			.update_largest_acked_seq_number(ack.ack_number(), full_ack, ack.rtt())
			.is_err()
		{
			return;
		}
		self.timers.trim_snd(self.sender.ready());
		if ack.rtt().is_some() {
			self.stats.tx_average_rtt = Some(self.sender.send_buffer.rtt().mean_as_duration());
		}
		if let Some(stats) = ack.statistics() {
			self.sender
				.send_buffer
				.apply_credit(ack.ack_number(), stats.buffer_available);
		}
		if let Some(full_ack) = full_ack {
			self.output.send_control(now, ControlTypes::Ack2(full_ack))
		}
	}

	pub(crate) fn handle_nak_packet(&mut self, now: Instant, nak: CompressedLossList) {
		self.stats.rx_nak += 1;
		// add_to_loss_list merges adjacent or overlapping pieces. Keep
		// disjoint ones separate: a peer may still hold media between them.
		let mut slots = self.output.drop_slots(&nak);
		for (loss, range) in self.sender.send_buffer.add_to_loss_list(nak) {
			match loss {
				Loss::Added => self.stats.tx_loss_data += u64::from(range.end - range.start),
				Loss::Dropped if slots > 0 => {
					slots -= 1;
					self.output
						.send_control(now, ControlTypes::new_drop_request(MsgNumber::new_truncate(0), range));
				}
				Loss::Ignored | Loss::Dropped => {}
			}
		}
	}

	/// Too-late drop is independent of pacing. SRT §3.2.9 sends the
	/// DropRequest only if a later NAK asks for these packets.
	pub(crate) fn expire(&mut self, now: Instant) {
		if let Some((range, bytes)) = self.sender.send_buffer.drop_too_late_packets(now) {
			self.stats.tx_dropped_data += u64::from(range.end - range.start);
			self.stats.tx_dropped_bytes += bytes.0;
		}
	}
}
