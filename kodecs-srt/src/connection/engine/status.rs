use std::time::Duration;

use tracing::info;

use crate::{Instant, Reason, api, packet::SocketId, protocol::time::Timers};

/// How the connection closes: each direction on its own, and then the link.
pub(crate) struct ConnectionStatus(api::Status);

impl ConnectionStatus {
	pub(super) fn new(flush_timeout: Duration, receive_timeout: Duration) -> Self {
		Self(api::Status::new(flush_timeout.as_nanos(), receive_timeout.as_nanos()))
	}

	pub(crate) fn is_open(&self) -> bool {
		!self.is_closed()
	}

	/// The first event that started closing the connection.
	pub(super) fn close_cause(&self) -> Option<Reason> {
		self.0.cause().map(reason)
	}

	pub(crate) fn is_closed(&self) -> bool {
		self.0.is_closed()
	}

	pub(super) fn sending(&self) -> bool {
		self.0.sends()
	}

	/// The deadline for flushing what the sender holds, once the data stream ended.
	pub(crate) fn sender_deadline(&self) -> Option<Instant> {
		self.0.flush_by().map(Instant::from_nanos)
	}

	/// Begins a turn. The peer that falls silent ends the network, and then it begins again.
	pub(super) fn begin(&mut self, now: Instant, timers: &mut Timers, drained: bool) -> api::Begin {
		let (idle, ack, nak) = (&timers.peer_idle, &mut timers.full_ack, &mut timers.nak);
		let begun = api::begin(&mut self.0, idle, ack, nak, now.nanos(), drained);
		if let api::Begin::Silent = begun {
			info!("the peer is silent, draining");
		}
		begun
	}

	/// Ends a turn: what became of a draining receiver, and whether to send our SHUTDOWN.
	pub(super) fn end(
		&mut self,
		now: Instant,
		pacer: &mut api::Pacer,
		ready: u32,
		waits: api::Waits,
	) -> (api::Drained, bool) {
		let mut end = |status: &mut api::Status| api::end(status, pacer, now.nanos(), ready, waits);
		if self.0.opened() {
			return end(&mut self.0);
		}
		self.logged(end)
	}

	/// What to do with a datagram that arrives.
	pub(super) fn hear(&mut self, now: Instant, timers: &Timers) -> api::Hear {
		let heard = api::hear(&mut self.0, &timers.peer_idle, now.nanos());
		if let api::Hear::Silent = heard {
			info!("the peer is silent, draining");
		}
		heard
	}

	/// Close at once for `cause`, draining neither side. What to tell the peer, whose handshake may be
	/// `unanswered` still.
	pub(super) fn abort(&mut self, unanswered: bool, cause: api::Cause) -> api::Bye {
		api::abort(&mut self.0, unanswered, cause)
	}

	pub(super) fn leave(&self, now: Instant, timers: &Timers, output: &api::Queue, idle: bool) -> api::Leave {
		api::leave(&self.0, &timers.snd, output, now.nanos(), idle)
	}

	/// When the connection next needs a turn.
	pub(super) fn sleep(&self, now: Instant, timers: &Timers, output: &api::Queue, needs: api::Needs) -> Instant {
		Instant::from_nanos(api::sleep(
			&self.0,
			&timers.peer_idle,
			&timers.full_ack,
			&timers.nak,
			output,
			now.nanos(),
			needs,
		))
	}

	/// Logs what a step changes.
	fn logged<T>(&mut self, step: impl FnOnce(&mut api::Status) -> T) -> T {
		let (sender, receiver) = (self.0.sender(), self.0.receiver());
		let result = step(&mut self.0);
		let (sends, receives) = (self.0.sender(), self.0.receiver());
		if sends != sender {
			info!(from = ?sender, to = ?sends, "sender is closing");
		}
		if receives != receiver {
			info!(from = ?receiver, to = ?receives, cause = ?self.0.cause(), "receiver is closing");
		}
		result
	}

	pub(crate) fn on_data_stream_closed(&mut self, now: Instant) {
		self.logged(|status| status.finish(now.nanos()));
	}

	/// The driver's socket is gone. Stop network I/O while media already owned by the receiver
	/// drains.
	pub(crate) fn disconnect(&mut self, now: Instant) {
		self.logged(|status| status.cut(now.nanos(), api::Cause::Socket));
	}

	/// Whether the application and the network still reach the protocol: it is neither closed nor
	/// draining what it already holds.
	pub(super) fn takes_input(&self) -> bool {
		self.0.hears()
	}

	#[cfg(test)]
	pub(crate) fn local_drain_deadline(&self) -> Option<Instant> {
		self.0.drain_by().map(Instant::from_nanos)
	}

	pub(crate) fn handle_shutdown_packet(&mut self, now: Instant, log_sockid: SocketId) {
		if self.0.shut(now.nanos()) {
			info!(socket_id = ?log_sockid, "received shutdown packet, draining");
		}
	}
}

fn reason(cause: api::Cause) -> Reason {
	match cause {
		api::Cause::Shutdown => Reason::Shutdown,
		api::Cause::PeerIdle => Reason::PeerIdle,
		api::Cause::Local => Reason::Local,
		api::Cause::Aborted => Reason::Aborted,
		api::Cause::Socket => Reason::Socket,
		api::Cause::Protocol => Reason::Protocol,
	}
}

#[cfg(test)]
mod model;
