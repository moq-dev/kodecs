use std::{
	net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
	time::Duration,
};

use rand::CryptoRng;

use super::{Config, Reason};
use crate::{
	Instant,
	connection::Connection as Opened,
	options::StreamId,
	packet::{Packet, SocketId},
	protocol::pending_connection::connect::{ConclusionStep, ConclusionWait, Connect, InductionStep, InductionWait},
	settings::KeySettings,
};

/// How often a caller repeats its handshake until it is answered, as libsrt's does.
const RETRY: Duration = Duration::from_millis(100);
/// How long a caller waits for the listener, as libsrt's `SRTO_CONNTIMEO` defaults to.
const TIMEOUT: Duration = Duration::from_secs(3);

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
	pub encryption: Option<KeySettings>,
}

/// A call the listener has not answered yet.
#[derive(Debug)]
pub(super) struct Dialing {
	remote: SocketAddr,
	phase: Phase,
	/// The handshake packet to send, until it is.
	pub(super) output: Option<Packet>,
	retry: Instant,
	timeout: Instant,
}

#[derive(Debug)]
#[expect(clippy::large_enum_variant, reason = "always boxed inside `State::Dialing`")]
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
	pub(super) fn start(now: Instant, dial: Dial, config: &Config, rng: &mut (impl CryptoRng + ?Sized)) -> Self {
		let remote = dial.remote;
		let local = dial.local.unwrap_or(match remote {
			SocketAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
			SocketAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
		});
		let (induction, (packet, _)) =
			Connect::new(remote, local, config.settings(dial.encryption), dial.stream_id, rng).start();
		Self {
			remote,
			phase: Phase::Induction(induction),
			output: Some(packet),
			retry: now.saturating_add(RETRY),
			timeout: now.saturating_add(TIMEOUT),
		}
	}

	pub(super) fn local_sockid(&self) -> SocketId {
		match &self.phase {
			Phase::Induction(connect) => connect.local_sockid,
			Phase::Conclusion(connect) => connect.local_sockid,
		}
	}

	pub(super) fn next_timer(&self) -> Instant {
		self.retry.min(self.timeout)
	}

	pub(super) fn handle_timeout(mut self, now: Instant) -> Step {
		if now >= self.timeout {
			return Step::Ended(Reason::Timeout);
		}
		if now >= self.retry {
			let (packet, _) = match &self.phase {
				Phase::Induction(connect) => connect.retransmit(),
				Phase::Conclusion(connect) => connect.retransmit(now),
			};
			self.output = Some(packet);
			self.retry = now.saturating_add(RETRY);
		}
		Step::Dialing(self)
	}

	/// Take a packet from `from`. Only the listener's can end the call.
	pub(super) fn handle(self, now: Instant, packet: Packet, from: SocketAddr) -> Step {
		if now >= self.timeout {
			return Step::Ended(Reason::Timeout);
		}
		let remote = self.remote;
		let ignored = |error| tracing::debug!(%remote, %from, %error, "ignored a handshake packet");
		let phase = match self.phase {
			Phase::Induction(connect) => match connect.handle_packet(Ok((packet, from)), now) {
				InductionStep::Concluding(connect, (packet, _)) => {
					return Step::Dialing(Self {
						phase: Phase::Conclusion(connect),
						output: Some(packet),
						retry: now.saturating_add(RETRY),
						..self
					});
				}
				InductionStep::Pending(connect) => Phase::Induction(connect),
				InductionStep::NotHandled(connect, error) => {
					ignored(error);
					Phase::Induction(connect)
				}
				InductionStep::Failure(_) => return Step::Ended(Reason::Socket),
			},
			Phase::Conclusion(connect) => match connect.conclude(packet, from, now) {
				Ok(ConclusionStep::Connected(opened)) => return Step::Opened(opened),
				Ok(ConclusionStep::Rejected(reject)) => return Step::Ended(Reason::Refused(reject.reason())),
				Ok(ConclusionStep::Pending(connect)) => Phase::Conclusion(connect),
				Ok(ConclusionStep::NotHandled(connect, error)) => {
					ignored(error);
					Phase::Conclusion(connect)
				}
				Ok(ConclusionStep::Failure(_)) => return Step::Ended(Reason::Socket),
				Err(error) => return Step::Ended(Reason::Handshake(error)),
			},
		};
		Step::Dialing(Self { phase, ..self })
	}
}
