use std::{collections::VecDeque, time::Duration};

use crate::Instant;

use crate::{
	connection::ConnectionSettings,
	packet::*,
	protocol::time::{TimeBase, Timer},
};

pub(crate) const KEEPALIVE: Duration = Duration::from_secs(1);

#[derive(Debug)]
pub(crate) struct Output {
	remote_sockid: SocketId,
	time_base: TimeBase,
	packets: VecDeque<ControlPacket>,
	/// All queued drop replies together fit one negotiated datagram's wire budget.
	drop_capacity: usize,
	nak_words: usize,
	nak_capacity: usize,
	keepalive: Timer,
}

impl Output {
	pub(crate) fn new(settings: &ConnectionSettings) -> Self {
		let nak_words = (usize::from(settings.max_recv_payload_size) / size_of::<u32>()).max(2);
		Self {
			nak_words,
			// Each newly discovered gap uses at most one word per missing packet.
			// Allow a trailing unused word per segment for an unsplit range,
			// and a separate periodic report of older losses.
			nak_capacity: usize::from(settings.recv_buffer_size).div_ceil(nak_words - 1) + 1,
			remote_sockid: settings.remote_sockid,
			time_base: TimeBase::new(settings.socket_start_time),
			packets: VecDeque::new(),
			drop_capacity: (usize::from(settings.max_recv_payload_size) + ControlPacket::HEADER_SIZE)
				/ ControlPacket::DROP_REQUEST_SIZE,
			keepalive: Timer::new(settings.socket_start_time, KEEPALIVE),
		}
	}

	pub(crate) fn is_empty(&self) -> bool {
		self.packets.is_empty()
	}

	/// Apart from loss and drop reports, one outstanding reply per kind.
	/// ACKs are cumulative and ACK2 samples the latest round trip.
	/// A Lite ACK must never replace a full ACK carrying flow credit.
	fn same_kind(a: &ControlTypes, b: &ControlTypes) -> bool {
		use ControlTypes::*;
		match (a, b) {
			(Nak(_), Nak(_)) => false,
			(Ack(a), Ack(b)) => a.full_ack_seq_number().is_some() == b.full_ack_seq_number().is_some(),
			(DropRequest { range: a, .. }, DropRequest { range: b, .. }) => a == b,
			(Srt(a), Srt(b)) => std::mem::discriminant(a) == std::mem::discriminant(b),
			_ => std::mem::discriminant(a) == std::mem::discriminant(b),
		}
	}

	pub(crate) fn drop_slots(&self, nak: &CompressedLossList) -> usize {
		// Answer at least one gap even when a one-word NAK is four bytes
		// shorter than a DropRequest. Periodic NAKs carry remaining gaps.
		let bytes = ControlPacket::HEADER_SIZE + nak.iter_compressed().count() * size_of::<u32>();
		let budget = (bytes / ControlPacket::DROP_REQUEST_SIZE).max(1);
		let pending = self
			.packets
			.iter()
			.filter(|p| matches!(p.control_type, ControlTypes::DropRequest { .. }))
			.count();
		budget.min(self.drop_capacity - pending)
	}

	pub(crate) fn send_control(&mut self, now: Instant, control: ControlTypes) {
		if let ControlTypes::Nak(next) = &control {
			let mut reports = self
				.packets
				.iter_mut()
				.rev()
				.filter_map(|packet| match &mut packet.control_type {
					ControlTypes::Nak(report) => Some(report),
					_ => None,
				});
			if let Some(last) = reports.next()
				&& (last.append(next, self.nak_words) || 1 + reports.count() >= self.nak_capacity)
			{
				return;
			}
		} else if let Some(i) = self
			.packets
			.iter()
			.position(|p| Self::same_kind(&p.control_type, &control))
		{
			self.packets.remove(i);
		}
		self.packets.push_back(self.stamp(now, control));
	}

	/// Only the initial listener response jumps the queue.
	pub(crate) fn send_control_first(&mut self, now: Instant, control: ControlTypes) {
		self.packets.push_front(self.stamp(now, control));
	}

	fn stamp(&self, now: Instant, control_type: ControlTypes) -> ControlPacket {
		ControlPacket {
			timestamp: self.time_base.timestamp_from(now),
			dest_sockid: self.remote_sockid,
			control_type,
		}
	}

	pub(crate) fn shutdown(&mut self, now: Instant) {
		self.clear();
		self.send_control(now, ControlTypes::Shutdown);
	}

	pub(crate) fn clear(&mut self) {
		self.packets.clear();
	}

	pub(crate) fn sent(&mut self, now: Instant) {
		self.keepalive.reset(now);
	}

	/// When an idle link next sends a keepalive.
	pub(crate) fn next_keepalive(&self) -> Instant {
		self.keepalive.next_instant()
	}

	pub(crate) fn next_packet(&self) -> Option<&ControlPacket> {
		self.packets.front()
	}

	pub(crate) fn pop_packet(&mut self) -> Option<ControlPacket> {
		self.packets.pop_front()
	}

	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self) {
		assert!(
			self.packets
				.iter()
				.filter(|p| matches!(p.control_type, ControlTypes::DropRequest { .. }))
				.count() <= self.drop_capacity
		);
		assert!(
			self.packets
				.iter()
				.filter(|p| matches!(p.control_type, ControlTypes::Nak(_)))
				.count() <= self.nak_capacity
		);
		for (i, packet) in self.packets.iter().enumerate() {
			assert!(
				self.packets
					.iter()
					.take(i)
					.all(|other| !Self::same_kind(&other.control_type, &packet.control_type))
			);
		}
	}
}
