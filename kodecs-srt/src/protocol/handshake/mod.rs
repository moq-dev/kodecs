use crate::{access::RejectReason, packet::ControlTypes};

/// This side's part in the handshake that opened a connection.
#[derive(Debug, Eq, PartialEq, Clone)]
pub(crate) enum Handshake {
	Connector,
	Listener {
		/// The response that tells the caller it is connected.
		response: Box<ControlTypes>,
		/// Whether it left. It goes out before anything else, stamped as it does.
		sent: bool,
	},
}

impl Handshake {
	pub(crate) fn is_unsent(&self) -> bool {
		matches!(self, Self::Listener { sent: false, .. })
	}

	/// The response still to send, once.
	pub(crate) fn take_unsent(&mut self) -> Option<ControlTypes> {
		match self {
			Self::Listener { response, sent } if !*sent => {
				*sent = true;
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
}
