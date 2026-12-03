use crate::packet::ControlTypes;

#[derive(Debug, Eq, PartialEq, Clone)]
pub(crate) enum Handshake {
	Connector,
	Listener(ControlTypes),
}

impl Handshake {
	/// The reply to a peer's handshake on an open connection: a listener repeats its response.
	pub(crate) fn handle_handshake(&self) -> Option<ControlTypes> {
		match self {
			Handshake::Listener(control) => Some(control.clone()),
			Handshake::Connector => None,
		}
	}
}
