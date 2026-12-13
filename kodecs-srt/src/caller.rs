//! The caller's handshake, which dials a listener and yields a
//! [`Connection`](crate::connection::Connection).

pub use crate::packet::control::Unsupported;
pub use crate::protocol::pending_connection::{
	ConclusionError, ConnectError, ConnectionReject,
	connect::{ConclusionStep, ConclusionWait, Configured, Connect, ConnectState, InductionStep, InductionWait},
};
