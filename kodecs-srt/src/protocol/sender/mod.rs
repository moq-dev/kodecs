pub(crate) mod buffer;
#[cfg(test)]
mod model;
#[cfg(test)]
mod test;

use bytes::Bytes;

use crate::{
	Instant, api, connection::ConnectionSettings, packet::*, protocol::time::TimeBase, settings::CipherSettings,
};

use buffer::SendBuffer;

/// The application's media on its way out.
pub(crate) struct Sender {
	/// Cuts messages into packets, and follows their rate.
	pub(crate) media: api::Media,
	remote: SocketId,
	pub(crate) buffer: SendBuffer,
}

impl Sender {
	pub(crate) fn new(settings: &ConnectionSettings, cipher: Option<CipherSettings>) -> Self {
		let base = TimeBase::new(settings.socket_start_time);
		Self {
			media: api::Media::new(base, settings.max_payload_size.0 as usize, settings.init_seq_num),
			remote: settings.remote_sockid,
			buffer: SendBuffer::new(settings, cipher),
		}
	}

	/// Cuts the next packet off what is left of a message, unless `first` is over and nothing is.
	fn cut(&mut self, origin: Instant, data: &mut Bytes, first: bool) -> (DataPacket, bool) {
		let piece = self.media.cut(origin.nanos(), data.len(), first);
		let packet = DataPacket {
			seq_number: piece.sequence,
			message_loc: PacketLocation::from_bits_truncate(piece.location),
			in_order_delivery: false,
			encryption: DataEncryption::None,
			retransmitted: false,
			message_number: piece.message,
			timestamp: piece.timestamp,
			dest_sockid: self.remote,
			payload: data.split_to(piece.size),
		};
		(packet, piece.last)
	}

	/// Buffers a message from `origin`, giving each packet evicted for it to `dropped` by its wire
	/// bytes. Gives the new time between packets, once the estimate of the rate is due.
	pub(crate) fn push(
		&mut self,
		now: Instant,
		origin: Instant,
		mut data: Bytes,
		mut dropped: impl FnMut(u64),
	) -> Option<u128> {
		let bytes = data.len() as u64;
		let mut packets = 0;
		loop {
			let (packet, last) = self.cut(origin, &mut data, packets == 0);
			packets += 1;
			if let Some(bytes) = self.buffer.push_data(packet) {
				dropped(bytes);
			}
			if last {
				return self.media.count(now.nanos(), packets, bytes);
			}
		}
	}
}
