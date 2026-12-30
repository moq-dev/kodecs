use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use super::{Config, Opened, Reason};
use crate::{
	Instant, api,
	options::{Encryption, StreamId},
	packet::{Packet, SocketId},
	protocol::pending_connection::connect::{ConclusionStep, ConclusionWait, Connect, InductionStep, InductionWait},
};

/// Who to call, and how.
#[derive(Clone, Debug)]
pub struct Dial {
	/// The listener's address.
	pub remote: SocketAddr,
	/// The local address to send from, or `None` to let the socket choose. An unspecified address
	/// is the same as `None`.
	pub local: Option<IpAddr>,
	/// What to ask the listener for, which it can read as an
	/// [`AccessControlList`](crate::access::AccessControlList).
	pub stream_id: Option<StreamId>,
	/// The passphrase and the one direction media flows in, or `None` for plaintext both ways.
	pub encryption: Option<Encryption>,
}

/// A call the listener has not answered yet.
#[derive(Debug)]
pub(super) struct Dialing {
	remote: SocketAddr,
	phase: Phase,
	/// The handshake packet to send, until it is.
	pub(super) output: Option<Packet>,
	/// When it repeats that, and gives up.
	call: api::Call,
}

#[derive(Debug)]
enum Phase {
	Induction(Connect<InductionWait>),
	Conclusion(Connect<ConclusionWait>),
}

/// Where a packet or the time leaves a call.
#[expect(clippy::large_enum_variant, reason = "short-lived and one per connection")]
pub(super) enum Step {
	Dialing(Dialing),
	Opened(Opened),
	Ended(Reason),
}

impl Dialing {
	pub(super) fn start(now: Instant, dial: Dial, config: &Config, seed: [u8; 32]) -> Self {
		let remote = dial.remote;
		let local = dial.local.unwrap_or(match remote {
			SocketAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
			SocketAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
		});
		let (induction, packet) =
			Connect::new(remote, local, config.settings(dial.encryption), dial.stream_id, seed).start();
		Self {
			remote,
			phase: Phase::Induction(induction),
			output: Some(packet),
			call: api::call(now.nanos()),
		}
	}

	pub(super) fn local_sockid(&self) -> SocketId {
		match &self.phase {
			Phase::Induction(connect) => connect.local_sockid,
			Phase::Conclusion(connect) => connect.local_sockid,
		}
	}

	pub(super) fn next_timer(&self) -> Instant {
		Instant::from_nanos(api::wake_call(self.call))
	}

	pub(super) fn handle_timeout(mut self, now: Instant) -> Step {
		match api::turn(&mut self.call, now.nanos()) {
			api::Turn::Expire => return Step::Ended(Reason::Timeout),
			api::Turn::Wait => {}
			api::Turn::Repeat => {
				self.output = Some(match &self.phase {
					Phase::Induction(connect) => connect.retransmit(),
					Phase::Conclusion(connect) => connect.retransmit(now),
				});
			}
		}
		Step::Dialing(self)
	}

	/// Take a packet from `from`. Only the listener's can end the call.
	pub(super) fn handle(self, now: Instant, packet: Packet, from: SocketAddr) -> Step {
		if now.nanos() >= self.call.timeout {
			return Step::Ended(Reason::Timeout);
		}
		let remote = self.remote;
		let ignored = |error| tracing::debug!(%remote, %from, %error, "ignored a handshake packet");
		let phase = match self.phase {
			Phase::Induction(connect) => match connect.handle_packet(packet, from, now) {
				InductionStep::Concluding(connect, packet) => {
					return Step::Dialing(Self {
						phase: Phase::Conclusion(connect),
						output: Some(packet),
						call: api::proceed(self.call, now.nanos()),
						..self
					});
				}
				InductionStep::Pending(connect) => Phase::Induction(connect),
				InductionStep::NotHandled(connect, error) => {
					ignored(error);
					Phase::Induction(connect)
				}
			},
			Phase::Conclusion(connect) => match connect.handle_packet(packet, from, now) {
				Ok(ConclusionStep::Connected(opened)) => return Step::Opened(opened),
				Ok(ConclusionStep::Refused(reason)) => return Step::Ended(Reason::Refused(reason)),
				Ok(ConclusionStep::Pending(connect)) => Phase::Conclusion(connect),
				Ok(ConclusionStep::NotHandled(connect, error)) => {
					ignored(error);
					Phase::Conclusion(connect)
				}
				Err(error) => return Step::Ended(Reason::Handshake(error)),
			},
		};
		Step::Dialing(Self { phase, ..self })
	}
}
