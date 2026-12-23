use std::{collections::VecDeque, time::Duration};

use crate::Instant;

use crate::{
	connection::ConnectionSettings,
	packet::*,
	protocol::time::{TimeBase, Timer},
};

#[derive(Debug)]
pub(crate) struct Output {
	remote_sockid: SocketId,
	time_base: TimeBase,
	packets: VecDeque<Packet>,
	/// How many of `packets` are retransmissions.
	retransmissions: usize,
	keepalive: Timer,
}

impl Output {
	pub(crate) fn new(settings: &ConnectionSettings) -> Self {
		Self {
			remote_sockid: settings.remote_sockid,
			time_base: TimeBase::new(settings.socket_start_time),
			packets: VecDeque::new(),
			retransmissions: 0,
			keepalive: Timer::new(settings.socket_start_time, Duration::from_secs(1)),
		}
	}

	pub(crate) fn is_empty(&self) -> bool {
		self.packets.is_empty()
	}

	pub(crate) fn send_control(&mut self, now: Instant, control: ControlTypes) {
		self.keepalive.reset(now);
		let packet = self.stamp(now, control);
		self.packets.push_back(packet);
	}

	/// Send `control` ahead of whatever is queued.
	pub(crate) fn send_control_first(&mut self, now: Instant, control: ControlTypes) {
		let packet = self.stamp(now, control);
		self.packets.push_front(packet);
	}

	fn stamp(&self, now: Instant, control: ControlTypes) -> Packet {
		Packet::Control(ControlPacket {
			timestamp: self.time_base.timestamp_from(now),
			dest_sockid: self.remote_sockid,
			control_type: control,
		})
	}

	pub(crate) fn shutdown(&mut self, now: Instant) {
		self.clear();
		self.send_control(now, ControlTypes::Shutdown);
	}

	pub(crate) fn clear(&mut self) {
		self.packets.clear();
		self.retransmissions = 0;
	}

	pub(crate) fn send_data(&mut self, now: Instant, data: DataPacket) {
		if data.retransmitted {
			self.retransmissions += 1;
		} else {
			self.keepalive.reset(now);
		}
		self.packets.push_back(Packet::Data(data));
	}

	pub(crate) fn has_retransmission(&self) -> bool {
		self.retransmissions > 0
	}

	pub(crate) fn sent_retransmission(&mut self, now: Instant) {
		self.keepalive.reset(now);
	}

	/// When an idle link next sends a keepalive.
	pub(crate) fn next_keepalive(&self) -> Instant {
		self.keepalive.next_instant()
	}

	pub(crate) fn ensure_alive(&mut self, now: Instant) {
		if self.keepalive.check_expired(now).is_some() {
			self.send_control(now, ControlTypes::KeepAlive)
		}
	}

	/// The packet [`Self::pop_packet`] takes next.
	pub(crate) fn next_packet(&self) -> Option<&Packet> {
		self.packets.front()
	}

	pub(crate) fn pop_packet(&mut self) -> Option<Packet> {
		let packet = self.packets.pop_front()?;
		if matches!(&packet, Packet::Data(data) if data.retransmitted) {
			self.retransmissions -= 1;
		}
		Some(packet)
	}
}
