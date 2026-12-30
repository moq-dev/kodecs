mod arq;
mod buffer;
#[cfg(test)]
mod drift;
#[cfg(test)]
mod history;

use crate::{
	Instant, api,
	connection::ConnectionSettings,
	packet::*,
	protocol::encryption::{Decryption, DecryptionError},
	settings::CipherSettings,
};

use arq::AutomaticRepeatRequestAlgorithm;

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum DataPacketError {
	// "Dropping packet {}, receive buffer full"
	BufferFull {
		seq_number: SeqNumber,
		buffer_size: usize,
	},
	// "Packet received too far in the future for configured receive buffer size. Discarding packet (buffer would need to be {} packets larger)"
	PacketTooEarly {
		seq_number: SeqNumber,
		buffer_available: usize,
		buffer_required: usize,
	},
	// "Too-late packet {} was received, discarding"
	PacketTooLate {
		seq_number: SeqNumber,
		seq_number_0: SeqNumber,
	},
	// "Duplicate packet {}"
	DiscardedDuplicate {
		seq_number: SeqNumber,
	},
	DecryptionError(DecryptionError),
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum DataPacketAction {
	Received { lrsn: SeqNumber, recovered: bool },
	ReceivedWithLoss(CompressedLossList),
	ReceivedWithLightAck { light_ack: SeqNumber, recovered: bool },
}

/// The peer's media on its way in.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) struct Receiver {
	pub(crate) arq: AutomaticRepeatRequestAlgorithm,
	pub(crate) decryption: Decryption,
	max_payload_size: usize,
}

impl Receiver {
	pub(crate) fn new(settings: &ConnectionSettings, cipher: Option<CipherSettings>) -> Self {
		Self {
			arq: AutomaticRepeatRequestAlgorithm::new(settings),
			decryption: Decryption::new(cipher),
			max_payload_size: settings.max_recv_payload_size.0 as usize,
		}
	}

	/// Takes a data packet. Gives what became of it, whether it was decrypted, and what to answer.
	pub(crate) fn handle_data(
		&mut self,
		now: Instant,
		mut data: DataPacket,
	) -> (api::Fate, bool, Option<ControlTypes>) {
		use api::Fate;
		// The buffer counts packets of at most a negotiated payload, so it takes none larger.
		if data.payload.len() > self.max_payload_size {
			return (Fate::Rejected, false, None);
		}
		let decrypted = self.decryption.decrypt(&mut data);
		let opened = decrypted.as_ref().is_ok_and(|bytes| *bytes > 0);
		let result = match decrypted {
			Ok(_) => self.arq.handle_data_packet(now, data),
			Err(e) => Err(DataPacketError::DecryptionError(e)),
		};
		let (fate, answer) = match result {
			Ok(DataPacketAction::ReceivedWithLoss(list)) => {
				let lost = list
					.iter_ranges()
					.map(|(first, last)| u64::from(last - first) + 1)
					.sum();
				(Fate::Stored(lost), Some(ControlTypes::Nak(list)))
			}
			Ok(DataPacketAction::ReceivedWithLightAck { light_ack, .. }) => (
				Fate::Stored(0),
				Some(ControlTypes::Ack(Acknowledgement::Lite(light_ack))),
			),
			Ok(DataPacketAction::Received { .. }) => (Fate::Stored(0), None),
			Err(DataPacketError::BufferFull { .. } | DataPacketError::PacketTooEarly { .. }) => (Fate::Rejected, None),
			Err(DataPacketError::PacketTooLate { .. }) => (Fate::Belated, None),
			Err(DataPacketError::DiscardedDuplicate { .. }) => (Fate::Duplicate, None),
			Err(DataPacketError::DecryptionError(_)) => (Fate::Sealed, None),
		};
		(fate, opened, answer)
	}
}
