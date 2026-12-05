use crate::packet::ControlTypes;

#[derive(Debug, Eq, PartialEq, Clone)]
pub(crate) enum Handshake {
	Connector,
	Listener(ControlTypes),
}
