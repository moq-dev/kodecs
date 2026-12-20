use crate::{Instant, packet::ControlTypes};
use std::time::Duration;

#[derive(Debug, Eq, PartialEq, Clone)]
pub(crate) enum Handshake {
	Connector,
	Listener(Box<ControlTypes>, ResponseDelay),
}

/// A listener derives keys after the driver timestamps its verdict. The first
/// connection turn bounds how late the peer could have received that stamp
/// apart from network transit, already covered by the RTT margin.
#[derive(Debug, Eq, PartialEq, Clone)]
pub(crate) enum ResponseDelay {
	Preparing(Instant),
	Bound(Duration),
}

impl Handshake {
	pub(crate) fn on_driver_turn(&mut self, now: Instant) {
		if let Self::Listener(_, delay) = self
			&& let ResponseDelay::Preparing(verdict) = *delay
		{
			*delay = ResponseDelay::Bound(now - verdict);
		}
	}

	pub(crate) fn response_delay(&self) -> Duration {
		match self {
			Self::Listener(_, ResponseDelay::Bound(delay)) => *delay,
			_ => Duration::ZERO,
		}
	}
}
