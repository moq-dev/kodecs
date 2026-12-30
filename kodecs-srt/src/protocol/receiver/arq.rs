use std::{ops::Range, time::Duration};

use bytes::Bytes;

use crate::{
	Instant, api,
	connection::ConnectionSettings,
	packet::*,
	protocol::{
		receiver::{
			DataPacketAction, DataPacketError,
			buffer::{MessageError, ReceiveBuffer},
		},
		time::Rtt,
	},
};

/// What arrived, and what it makes the receiver tell the peer.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct AutomaticRepeatRequestAlgorithm {
	receive_buffer: ReceiveBuffer,
	feedback: api::Feedback,
}

impl AutomaticRepeatRequestAlgorithm {
	pub(crate) fn new(settings: &ConnectionSettings) -> Self {
		Self {
			receive_buffer: ReceiveBuffer::new(
				settings.peer_clock,
				settings.recv_tsbpd_latency,
				settings.too_late_packet_drop,
				settings.init_seq_num,
				settings.recv_buffer_size,
			),
			// A NAK's header matches a data packet's, so its loss list gets a payload's bytes in 32-bit
			// words.
			feedback: api::Feedback::new(
				settings.recv_tsbpd_latency.as_nanos(),
				Rtt::initial(settings.rtt),
				settings.max_recv_payload_size.0 as usize / 4,
			),
		}
	}

	/// What the core knows of the packets that arrived.
	pub(crate) fn store(&self) -> &api::Store {
		&self.receive_buffer.store
	}

	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self) {
		self.receive_buffer.assert_bounded();
	}

	/// Whether packets arrived that no answered ACK names.
	pub(crate) fn has_unacked(&self) -> bool {
		self.feedback.owes(self.store())
	}

	pub(crate) fn next_message_release_time(&self) -> Option<Instant> {
		self.store().next_release().map(Instant::from_nanos)
	}

	pub(crate) fn rx_acknowledged_time(&self) -> Duration {
		Duration::from_micros(self.store().duration().into())
	}

	/// Drop what only another packet could complete, once none can arrive.
	pub(crate) fn finish(&mut self) {
		self.receive_buffer.finish();
	}

	pub(crate) fn clear(&mut self) {
		self.receive_buffer.clear();
		self.feedback.reset(&self.receive_buffer.store);
	}

	/// Whether the drift of a packet the peer stamped `ts` as it left moves its clock.
	pub(crate) fn sample_drift(&mut self, now: Instant, ts: TimeStamp) -> bool {
		self.receive_buffer.store.drift(now.nanos(), ts.0) != 0
	}

	pub(crate) fn on_full_ack_event(&mut self, now: Instant) -> Option<Acknowledgement> {
		self.feedback.full(now.nanos(), &self.receive_buffer.store)
	}

	pub(crate) fn on_nak_event(&mut self, now: Instant) -> Option<CompressedLossList> {
		self.feedback.nak(now.nanos(), &mut self.receive_buffer.store)
	}

	pub(crate) fn handle_data_packet(
		&mut self,
		now: Instant,
		packet: DataPacket,
	) -> Result<DataPacketAction, DataPacketError> {
		use DataPacketAction::*;
		let (seq_number, size) = (packet.seq_number, packet.payload.len());
		let action = self.receive_buffer.push_packet(now, packet)?;
		let Received { lrsn, recovered } = action else {
			return Ok(action);
		};
		let store = &self.receive_buffer.store;
		let light = self.feedback.arrive(now.nanos(), seq_number.0, size, recovered, store);
		Ok(if light {
			ReceivedWithLightAck {
				light_ack: lrsn,
				recovered,
			}
		} else {
			action
		})
	}

	/// The new estimate, if the ACK2 measures a round trip.
	pub(crate) fn handle_ack2_packet(&mut self, now: Instant, number: FullAckSeqNumber) -> Option<Rtt> {
		self.feedback.answer(now.nanos(), number)
	}

	pub(crate) fn handle_drop_request(&mut self, range: Range<SeqNumber>) -> usize {
		self.receive_buffer.drop_packets(range)
	}

	pub(crate) fn pop_next_message(&mut self, now: Instant) -> Result<Option<(Instant, Bytes)>, MessageError> {
		self.receive_buffer.pop_next_message(now)
	}
}

#[cfg(test)]
mod test;
