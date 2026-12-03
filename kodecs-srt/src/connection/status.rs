use std::time::Duration;

use crate::Instant;

use tracing::info;

use crate::settings::SocketId;

#[derive(Debug, Clone, Eq, PartialEq)]
enum Status {
	Open(Duration),    // (flush_timeout)
	Shutdown(Instant), // (flush_deadline)
	Drain(Instant),    // (drain_deadline)
	Closed,
}

#[derive(Debug)]
pub(crate) struct ConnectionStatus {
	connection: Status,
	sender: Status,
	receiver: Status,
}

impl ConnectionStatus {
	#[cfg(test)]
	pub(crate) fn new(flush_timeout: Duration) -> Self {
		Self::with_timeouts(flush_timeout, flush_timeout)
	}

	pub(super) fn with_timeouts(flush_timeout: Duration, receive_timeout: Duration) -> Self {
		Self {
			connection: Status::Open(flush_timeout),
			receiver: Status::Open(receive_timeout),
			sender: Status::Open(flush_timeout),
		}
	}

	pub(crate) fn is_open(&self) -> bool {
		!self.is_closed()
	}

	pub(crate) fn is_closed(&self) -> bool {
		matches!(self.connection, Status::Closed)
	}

	/// The deadline for flushing what the sender holds, once the data stream ended.
	pub(crate) fn sender_deadline(&self) -> Option<Instant> {
		match self.sender {
			Status::Shutdown(deadline) | Status::Drain(deadline) => Some(deadline),
			_ => None,
		}
	}

	pub(crate) fn on_data_stream_closed(&mut self, now: Instant) {
		use Status::*;
		if let Open(timeout) = self.sender {
			info!("data stream closed, sender is in shutdown");
			self.sender = Shutdown(now.saturating_add(timeout));
		}
	}

	pub(crate) fn on_socket_closed(&mut self, now: Instant) {
		use Status::*;
		if let Open(timeout) = self.receiver {
			info!("socket closed, receiver is draining");
			self.receiver = Drain(now.saturating_add(timeout));
		}
	}

	/// Stop network I/O while media already owned by the receiver drains.
	pub(crate) fn peer_idle(&mut self, now: Instant) {
		self.on_socket_closed(now);
		self.sender = Status::Closed;
		self.connection = self.receiver.clone();
	}

	pub(crate) fn local_drain_deadline(&self) -> Option<Instant> {
		match self.connection {
			Status::Drain(deadline) => Some(deadline),
			_ => None,
		}
	}

	pub(crate) fn close(&mut self) {
		self.connection = Status::Closed;
		self.sender = Status::Closed;
		self.receiver = Status::Closed;
	}

	pub(crate) fn handle_shutdown_packet(&mut self, now: Instant, log_sockid: SocketId) {
		use Status::*;
		if let Open(timeout) = self.receiver {
			info!(socket_id = ?log_sockid, ?timeout, "received shutdown packet, draining");
			self.receiver = Drain(now.saturating_add(timeout));
		}
	}

	pub(crate) fn check_sender_shutdown(
		&mut self,
		now: Instant,
		send_buffer_flushed: bool,
		receive_buffer_flushed: bool,
		output_empty: bool,
	) -> bool {
		use Status::*;
		let result = match self.sender {
			Shutdown(timeout) if send_buffer_flushed && output_empty || now > timeout => {
				info!("sender Shutdown -> Drain");
				self.sender = Drain(timeout);
				true
			}
			Drain(timeout) if send_buffer_flushed && output_empty || now > timeout => {
				info!("sender Drain -> Closed");
				self.sender = Closed;
				false
			}
			_ => false,
		};
		if matches!(self.sender, Closed) && receive_buffer_flushed && output_empty {
			info!("sender closed and receiver flushed, socket is closed");
			self.connection = Closed;
		}
		result
	}

	pub(crate) fn check_receive_close_timeout(
		&mut self,
		now: Instant,
		receive_buffer_flushed: bool,
		log_sockid: SocketId,
	) -> bool {
		use Status::*;
		match self.receiver {
			Shutdown(_) | Drain(_) if receive_buffer_flushed => {
				self.receiver = Closed;
				self.connection = Closed;
				info!(socket_id = ?log_sockid, "receiver closed and flushed, connection is closed");
				false
			}
			Shutdown(timeout) | Drain(timeout) if now >= timeout => {
				self.receiver = Closed;
				self.connection = Closed;
				info!(
					socket_id = ?log_sockid,
					late = ?(now - timeout),
					"receiver timed out flushing, connection is closed"
				);
				true
			}
			_ => false,
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn open_close() {
		let timeout = Duration::from_secs(10);
		let mut status = ConnectionStatus::new(timeout);

		assert!(status.is_open());
		assert!(!status.is_closed());

		let now = Instant::ZERO;
		status.on_socket_closed(now);

		assert!(status.is_open());
		assert!(!status.is_closed());
	}
}
