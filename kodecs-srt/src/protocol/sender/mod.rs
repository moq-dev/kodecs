mod buffer;
mod congestion_control;
mod encapsulate;

use std::{convert::TryFrom, time::Duration};

use crate::Instant;

use bytes::Bytes;

use crate::{
	connection::{ConnectionSettings, ConnectionStatus},
	options::*,
	packet::*,
	protocol::{
		output::Output,
		time::{TimeBase, Timers},
	},
	statistics::SocketStatistics,
};

use buffer::{AckAction, Loss, SendBuffer, SenderAction};
use congestion_control::SenderCongestionControl;
use encapsulate::Encapsulation;

#[derive(Debug)]
pub(crate) struct Sender {
	time_base: TimeBase,
	encapsulation: Encapsulation,
	send_buffer: SendBuffer,
	congestion_control: SenderCongestionControl,
}

impl Sender {
	pub(crate) fn new(settings: ConnectionSettings) -> Self {
		Self {
			time_base: TimeBase::new(settings.socket_start_time),
			encapsulation: Encapsulation::new(&settings),
			send_buffer: SendBuffer::new(&settings),
			congestion_control: SenderCongestionControl::new(settings.bandwidth.clone()),
		}
	}

	pub(crate) fn is_flushed(&self) -> bool {
		self.send_buffer.is_flushed()
	}

	/// Whether the pacing timer has work, given the sender's drain `deadline` once closing.
	pub(crate) fn has_packets_to_send(&self, deadline: Option<Instant>) -> bool {
		self.send_buffer
			.has_packets_to_send(deadline.map(|deadline| self.time_base.timestamp_from(deadline)))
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
	pub(crate) fn assert_bounded(&self) {
		self.send_buffer.assert_bounded();
	}
}

pub(crate) struct SenderContext<'a> {
	status: &'a mut ConnectionStatus,
	timers: &'a mut Timers,
	output: &'a mut Output,
	stats: &'a mut SocketStatistics,
	sender: &'a mut Sender,
}

impl<'a> SenderContext<'a> {
	pub(crate) fn new(
		status: &'a mut ConnectionStatus,
		timers: &'a mut Timers,
		output: &'a mut Output,
		stats: &'a mut SocketStatistics,
		sender: &'a mut Sender,
	) -> Self {
		Self {
			status,
			timers,
			output,
			stats,
			sender,
		}
	}

	pub(crate) fn handle_data(&mut self, now: Instant, item: (Instant, Bytes)) {
		let (time, data) = item;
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

		match self.sender.send_buffer.update_largest_acked_seq_number(
			ack.ack_number(),
			ack.full_ack_seq_number(),
			ack.rtt(),
		) {
			Ok(AckAction {
				received: _,
				recovered: _,
				send_ack2,
			}) => {
				if let Some(stats) = ack.statistics() {
					self.sender
						.send_buffer
						.apply_credit(ack.ack_number(), stats.buffer_available);
				}
				if let Some(full_ack) = send_ack2 {
					self.output.send_control(now, ControlTypes::Ack2(full_ack))
				}
			}
			Err(_error) => {
				// self.warn("ack", now, &error);
				// TODO: add statistic
				// self.statistics.rx_ack2_errors += 1;
			}
		}
	}

	pub(crate) fn handle_nak_packet(&mut self, now: Instant, nak: CompressedLossList) {
		self.stats.rx_nak += 1;
		// 1) Add all sequence numbers carried in the NAK into the sender's loss list.
		for (loss, range) in self.sender.send_buffer.add_to_loss_list(nak) {
			//self.debug("nak", now, &(&loss, &range));
			use Loss::*;
			match loss {
				// A range of packets never sent isn't a loss: the peer's report is bogus.
				Ignored => {}
				Added => {
					self.stats.tx_loss_data += u64::from(range.end - range.start);
				}
				// Already counted in `tx_dropped_data` when they were dropped.
				Dropped => {
					// On a Live stream, where each packet is a message, just one NAK with
					// a compressed packet loss interval of significant size (e.g. [1,
					// 100_000] will result in a deluge of message drop request packet
					// transmissions from the sender, resembling a DoS attack on the receiver.
					// Even more pathological, this is most likely to happen when we absolutely
					// do not want it to happen, such as during periods of decreased network
					// throughput.
					//
					// For this reason, this implementation is explicitly inconsistent with the
					// reference implementation, which only sends a single message per message
					// drop request, if the message is still in the send buffer. We always send
					self.output
						.send_control(now, ControlTypes::new_drop_request(MsgNumber::new_truncate(0), range))
				}
			}
		}
	}

	pub(crate) fn on_snd_event(&mut self, now: Instant, elapsed_periods: u32) {
		use SenderAction::*;
		let ts_now = self.sender.time_base.timestamp_from(now);
		let deadline = self
			.status
			.sender_deadline()
			.map(|deadline| self.sender.time_base.timestamp_from(deadline));
		let actions = self
			.sender
			.send_buffer
			.next_snd_actions(ts_now, elapsed_periods, deadline);
		for action in actions {
			match action {
				Close => {
					self.output.shutdown(now);
					self.status.close();
					break;
				}
				Send(d, km) => {
					if let Some(km) = km {
						self.output.send_control(
							now,
							ControlTypes::Srt(SrtControlPacket::KeyRefreshRequest(Box::new(km))),
						);
					}
					if d.encryption != DataEncryption::None {
						self.stats.tx_encrypted_data += 1;
					}
					self.stats.tx_unique_data += 1;
					self.output.send_data(now, d);
				}
				RetransmitNak(d) => {
					self.stats.tx_retransmit_data += 1;
					self.output.send_data(now, d);
				}
				RetransmitRto(d) => {
					self.stats.tx_retransmit_data += 1;
					self.output.send_data(now, d);
				}
				Drop(range, bytes) => {
					self.stats.tx_dropped_data += u64::from(range.end - range.start);
					self.stats.tx_dropped_bytes += bytes.0;
				}
				WaitForInput => {
					break;
				}
				WaitForAck { .. } => {
					break;
				}
			}
		}
	}
}
