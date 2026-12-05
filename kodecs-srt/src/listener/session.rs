use std::net::SocketAddr;

use crate::Instant;

use crate::{
	packet::Packet,
	protocol::pending_connection::{ConnectionResult, listen::Listen},
};

use super::*;

#[derive(Debug)]
#[allow(
	clippy::large_enum_variant,
	reason = "short-lived and one per connection, so boxing buys nothing"
)]
pub(super) enum SessionState {
	Pending(Listen),
	Rejecting(Option<(Packet, SocketAddr)>),
	Dropping,
	Opening,
	Open,
}

impl SessionState {
	pub(super) fn handle_packet(
		&mut self,
		now: Instant,
		session_id: SessionId,
		packet: (Packet, SocketAddr),
	) -> Action<'static> {
		use SessionState::*;
		match self {
			Pending(listen) => {
				let result = listen.handle_packet(now, packet);
				self.handle_connection_result(session_id, result)
			}
			Rejecting(reject) => Action::RejectConnection(session_id, reject.clone()),
			Opening => Action::WaitForInput,
			Open => Action::DelegatePacket(session_id, packet),
			Dropping => Action::DropConnection(session_id),
		}
	}

	pub(super) fn handle_access_control_response(
		&mut self,
		session_id: SessionId,
		response: AccessControlResponse,
	) -> Action<'static> {
		use SessionState::*;
		match self {
			Pending(listen) => {
				let result = listen.handle_access_control_response(response);
				self.handle_connection_result(session_id, result)
			}
			Rejecting(reject) => {
				let reject = reject.clone();
				self.reject(session_id, reject)
			}
			// A verdict that outlived its handshake, now open again from the same address.
			Opening | Open => Action::WaitForInput,
			Dropping => Action::DropConnection(session_id),
		}
	}

	fn handle_connection_result(&mut self, session_id: SessionId, result: ConnectionResult) -> Action<'static> {
		use ConnectionResult::*;
		match result {
			NotHandled(_) => Action::WaitForInput,
			Reject(p, _) => self.reject(session_id, p),
			SendPacket(p) => Action::SendPacket(p),
			Connected(p, c) => {
				*self = SessionState::Opening;
				Action::OpenConnection(session_id, Box::new((p, c)))
			}
			RequestAccess(r) => Action::RequestAccess(session_id, r),
			NoAction | Failure(_) => unreachable!("a listener's handshake sees no I/O and never idles"),
		}
	}

	fn reject(&mut self, session_id: SessionId, packet: Option<(Packet, SocketAddr)>) -> Action<'static> {
		if !matches!(self, SessionState::Rejecting(_)) {
			*self = SessionState::Rejecting(packet.clone());
		}
		Action::RejectConnection(session_id, packet)
	}
}
