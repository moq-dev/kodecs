use crate::{Instant, access::RejectReason, packet::ControlTypes};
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
	/// The response goes out first, stamped as it does, so nothing delays it.
	Unsent,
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

	/// Have the connection send the response, rather than its driver.
	pub(crate) fn defer_response(&mut self) {
		if let Self::Listener(_, delay) = self {
			*delay = ResponseDelay::Unsent;
		}
	}

	pub(crate) fn is_unsent(&self) -> bool {
		matches!(self, Self::Listener(_, ResponseDelay::Unsent))
	}

	/// The response still to send, once.
	pub(crate) fn take_unsent(&mut self) -> Option<ControlTypes> {
		match self {
			Self::Listener(response, delay @ ResponseDelay::Unsent) => {
				*delay = ResponseDelay::Bound(Duration::ZERO);
				Some(response.as_ref().clone())
			}
			_ => None,
		}
	}

	/// A refusal to send instead of the response, if that has yet to leave.
	pub(crate) fn take_rejection(&mut self, reason: RejectReason) -> Option<ControlTypes> {
		match self.take_unsent()? {
			ControlTypes::Handshake(response) => Some(ControlTypes::Handshake(response.into_rejection(reason))),
			response => unreachable!("a listener answers with a handshake, not {response:?}"),
		}
	}

	pub(crate) fn response_delay(&self) -> Duration {
		match self {
			Self::Listener(_, ResponseDelay::Bound(delay)) => *delay,
			_ => Duration::ZERO,
		}
	}
}
