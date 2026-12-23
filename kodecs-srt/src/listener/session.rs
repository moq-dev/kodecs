use std::mem;
use std::net::SocketAddr;

use crate::Instant;

use crate::{
	packet::Packet,
	protocol::pending_connection::listen::{
		AccessControlOutcome, AccessControlWait, ConclusionWait, Listen, ListenPacketOutcome,
	},
};

use super::*;

/// The handshakes are boxed, so an open session costs none of their memory.
#[derive(Debug)]
pub(super) enum SessionState {
	AccessControlWait(Box<Listen<AccessControlWait>>),
	Rejecting(RejectReason, Box<(Packet, SocketAddr)>),
	Dropping,
	Opening,
	Open,
}

impl SessionState {
	/// The session `packet`, a conclusion echoing `listen`'s cookie, opens as `session_id`, and
	/// the access check or refusal it asks for. None if it isn't a version 5 handshake, so every
	/// session is one the driver is asked about or its caller is refused.
	pub(super) fn conclude(
		listen: Listen<ConclusionWait>,
		now: Instant,
		session_id: SessionId,
		packet: (Packet, SocketAddr),
	) -> Option<(Self, Action<'static>)> {
		match listen.handle_packet(now, packet) {
			ListenPacketOutcome::RequestAccess(listen, r) => {
				Some((Self::AccessControlWait(listen), Action::RequestAccess(session_id, r)))
			}
			ListenPacketOutcome::Reject(p, r) => {
				let reason = r.reason();
				Some((
					Self::Rejecting(reason, Box::new(p.clone())),
					Action::RejectConnection(session_id, reason, p),
				))
			}
			ListenPacketOutcome::NotHandled(_) => None,
		}
	}

	/// When the caller began waiting for an answer, if it still does.
	pub(super) fn waiting_since(&self) -> Option<Instant> {
		match self {
			Self::AccessControlWait(listen) => Some(listen.arrived()),
			_ => None,
		}
	}

	pub(super) fn is_pending(&self) -> bool {
		matches!(self, Self::AccessControlWait(_))
	}

	/// Whether its caller is remembered once it ends: it answered the caller, so a late copy
	/// of the conclusion must not open it again. One that never answered can start over.
	pub(super) fn retires(&self) -> bool {
		matches!(self, Self::Open | Self::Rejecting(..))
	}

	pub(super) fn handle_packet(&self, session_id: SessionId, packet: (Packet, SocketAddr)) -> Action<'static> {
		match self {
			Self::AccessControlWait(_) | Self::Opening => Action::WaitForInput,
			Self::Rejecting(reason, reject) => Action::RejectConnection(session_id, *reason, (**reject).clone()),
			Self::Open => Action::DelegatePacket(session_id, packet),
			Self::Dropping => Action::DropConnection(session_id),
		}
	}

	pub(super) fn handle_access_control_response(
		&mut self,
		now: Instant,
		session_id: SessionId,
		response: AccessControlResponse,
	) -> Action<'static> {
		use SessionState::*;
		match mem::replace(self, Dropping) {
			AccessControlWait(listen) => match listen.handle_access_control_response(now, response) {
				AccessControlOutcome::Connected(p, c) => {
					*self = Opening;
					Action::OpenConnection(session_id, Box::new((Some(p), c)))
				}
				AccessControlOutcome::Reject(p, r) => {
					let reason = r.reason();
					*self = Rejecting(reason, Box::new(p.clone()));
					Action::RejectConnection(session_id, reason, p)
				}
			},
			Rejecting(reason, reject) => {
				let action = Action::RejectConnection(session_id, reason, (*reject).clone());
				*self = Rejecting(reason, reject);
				action
			}
			// A verdict that outlived its handshake, now open again from the same address.
			Opening => {
				*self = Opening;
				Action::WaitForInput
			}
			Open => {
				*self = Open;
				Action::WaitForInput
			}
			Dropping => Action::DropConnection(session_id),
		}
	}
}
