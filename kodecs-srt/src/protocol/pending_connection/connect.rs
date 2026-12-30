use std::{
	fmt,
	net::{IpAddr, SocketAddr},
};

use ConnectError::*;

use crate::{
	Instant,
	access::RejectReason,
	api::{self, Answer, Phase, Step},
	connection::Opened,
	options::{KeySize, StreamId},
	packet::*,
	rng::Rng,
	settings::{CipherSettings, ConnInitSettings},
};

use super::{ConnectError, HandshakeError};

/// Initial state before the induction packet has been sent.
pub(crate) struct Configured;

/// Waiting for the listener's induction response; retains the induction packet for retransmission.
pub(crate) struct InductionWait {
	cipher: Option<CipherSettings>,
	packet: ControlPacket,
}

/// Waiting for the listener's conclusion response; retains the conclusion it answers.
pub(crate) struct ConclusionWait {
	conclusion: HandshakeControlInfo,
	/// When the conclusion was first sent, which starts this side's clock.
	sent: Instant,
	cipher: Option<CipherSettings>,
}

/// Outcome of feeding a received packet into [`Connect<InductionWait>::handle_packet`].
#[derive(Debug)]
pub(crate) enum InductionStep {
	/// Induction succeeded: send the conclusion packet and continue in [`ConclusionWait`].
	Concluding(Connect<ConclusionWait>, Packet),
	/// No state change (unsolicited packet).
	Pending(Connect<InductionWait>),
	/// The packet was unexpected; stay in [`InductionWait`].
	NotHandled(Connect<InductionWait>, ConnectError),
}

/// Outcome of feeding a received packet into [`Connect<ConclusionWait>::handle_packet`].
#[derive(Debug)]
pub(crate) enum ConclusionStep {
	/// The handshake is over.
	Connected(Opened),
	/// The listener refused the call.
	Refused(RejectReason),
	/// No state change (unsolicited packet or duplicate induction).
	Pending(Connect<ConclusionWait>),
	/// The packet was unexpected; stay in [`ConclusionWait`].
	NotHandled(Connect<ConclusionWait>, ConnectError),
}

/// An SRT caller handshake in phase `S`: [`Configured`], [`InductionWait`], then [`ConclusionWait`],
/// which yields an [`Opened`].
pub(crate) struct Connect<S = Configured> {
	remote: SocketAddr,
	local_addr: IpAddr,
	init_settings: ConnInitSettings,
	streamid: Option<StreamId>,
	pub(crate) local_sockid: SocketId,
	pub(crate) starting_send_seqnum: SeqNumber,
	/// Draws the connection's keys.
	rng: Rng,
	state: S,
}

impl<S> fmt::Debug for Connect<S> {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		f.debug_struct("Connect")
			.field("remote", &self.remote)
			.field("local_sockid", &self.local_sockid)
			.finish_non_exhaustive()
	}
}

impl<S> Connect<S> {
	fn enter<T>(self, state: T) -> Connect<T> {
		Connect {
			remote: self.remote,
			local_addr: self.local_addr,
			init_settings: self.init_settings,
			streamid: self.streamid,
			local_sockid: self.local_sockid,
			starting_send_seqnum: self.starting_send_seqnum,
			rng: self.rng,
			state,
		}
	}

	fn terms(&self) -> api::Terms {
		self.init_settings.terms(self.local_sockid)
	}
}

impl Connect<Configured> {
	/// Configure a new caller handshake targeting `remote`, drawing its socket id, sequence
	/// numbers, and keys from `seed`.
	pub(crate) fn new(
		remote: SocketAddr,
		local_addr: IpAddr,
		init_settings: ConnInitSettings,
		streamid: Option<StreamId>,
		seed: [u8; 32],
	) -> Self {
		let mut rng = Rng::from_seed(seed);
		Connect {
			remote,
			local_addr,
			init_settings,
			streamid,
			local_sockid: rng.socket(),
			starting_send_seqnum: rng.sequence(),
			rng,
			state: Configured,
		}
	}

	/// Build the initial induction packet and advance to [`InductionWait`].
	pub(crate) fn start(mut self) -> (Connect<InductionWait>, Packet) {
		let address = match self.local_addr {
			IpAddr::V4(ip) => api::address(ip.octets()),
			IpAddr::V6(ip) => ip.octets(),
		};
		let packet = api::induction(self.terms(), self.starting_send_seqnum, address);
		// Derive keys before the driver samples the conclusion timestamp. Otherwise
		// libsrt adds the derivation time to every media playout deadline.
		let settings = &self.init_settings;
		let encryption = settings.encryption.as_ref();
		let cipher =
			encryption.map(|encryption| CipherSettings::new_random(encryption, &settings.key_refresh, &mut self.rng));
		let state = InductionWait {
			cipher,
			packet: packet.clone(),
		};
		(self.enter(state), packet.into())
	}
}

impl Connect<InductionWait> {
	/// The induction packet to retransmit on timeout.
	pub(crate) fn retransmit(&self) -> Packet {
		self.state.packet.clone().into()
	}

	/// Take a packet from `from` while waiting for the listener's induction response.
	pub(crate) fn handle_packet(mut self, packet: Packet, from: SocketAddr, now: Instant) -> InductionStep {
		if packet.dest_sockid() != self.local_sockid {
			return InductionStep::Pending(self);
		}
		let listener = match super::handshake(packet) {
			Ok((_, shake)) => shake,
			Err(e) => return InductionStep::NotHandled(self, e),
		};
		let error = match api::advance(Phase::Induction, &listener, from == self.remote) {
			Step::Proceed => {
				let encryption = self.init_settings.encryption.as_ref();
				let packet = api::conclusion(
					self.terms(),
					&listener,
					self.starting_send_seqnum,
					encryption.map_or(KeySize::Unspecified, |ks| ks.key_size).as_raw(),
					self.state
						.cipher
						.as_ref()
						.and_then(CipherSettings::wrap_keying_material),
					self.streamid.as_deref().cloned(),
				);
				let ControlTypes::Handshake(conclusion) = packet.control_type.clone() else {
					unreachable!("a conclusion is a handshake");
				};
				let state = ConclusionWait {
					conclusion,
					sent: now,
					cipher: self.state.cipher.take(),
				};
				return InductionStep::Concluding(self.enter(state), packet.into());
			}
			Step::WrongHost => UnexpectedHost(self.remote, from),
			Step::WrongVersion(version) => UnsupportedProtocolVersion(version),
			_ => InductionExpected,
		};
		InductionStep::NotHandled(self, error)
	}
}

impl Connect<ConclusionWait> {
	/// The conclusion packet to retransmit on timeout at `now`.
	///
	/// It is stamped with the time since the first conclusion was sent: libsrt anchors the
	/// caller's clock at the arrival of whichever conclusion reaches it, so a retransmission
	/// stamped 0 would delay the caller's playout by however late it arrived.
	pub(crate) fn retransmit(&self, now: Instant) -> Packet {
		let packet = ControlPacket {
			timestamp: TimeStamp(0) + (now - self.state.sent),
			dest_sockid: SocketId(0),
			control_type: ControlTypes::Handshake(self.state.conclusion.clone()),
		};
		packet.into()
	}

	/// Process a packet from `from`, failing if the listener's answer leaves this caller unable
	/// to connect.
	pub(crate) fn handle_packet(
		self,
		packet: Packet,
		from: SocketAddr,
		now: Instant,
	) -> Result<ConclusionStep, HandshakeError> {
		if packet.dest_sockid() != self.local_sockid {
			return Ok(ConclusionStep::Pending(self));
		}
		let (timestamp, shake) = match super::handshake(packet) {
			Ok(hs) => hs,
			Err(e) => return Ok(ConclusionStep::NotHandled(self, e)),
		};
		let conclusion = &self.state.conclusion;
		let phase = Phase::Conclusion(conclusion.syn_cookie, conclusion.init_seq_num);
		let error = match api::advance(phase, &shake, from == self.remote) {
			Step::Ignore => return Ok(ConclusionStep::Pending(self)),
			Step::Refused(code) => match code.try_into() {
				Ok(reason) => return Ok(ConclusionStep::Refused(reason)),
				Err(_) => ConclusionExpected,
			},
			Step::WrongHost => UnexpectedHost(self.remote, from),
			Step::WrongVersion(version) => UnsupportedProtocolVersion(version),
			Step::Proceed => match api::answer(self.terms(), conclusion, &shake) {
				Answer::Open(agreed) => {
					let sent = self.state.sent;
					let arrival = (from, now, timestamp);
					let settings =
						self.init_settings
							.open(agreed, self.local_sockid, &shake, arrival, (sent, now - sent));
					return Ok(ConclusionStep::Connected(Opened {
						settings,
						cipher: self.state.cipher,
						response: None,
					}));
				}
				Answer::Ignore => return Ok(ConclusionStep::Pending(self)),
				Answer::FlowWindow => return Err(HandshakeError::FlowWindow),
				Answer::Unsupported(feature) => return Err(HandshakeError::Unsupported(Unsupported::of(feature))),
				Answer::PacketSize => return Err(HandshakeError::PacketSize(shake.max_segment_size.0)),
				Answer::Encryption => return Err(HandshakeError::Encryption),
				Answer::Direction => return Err(HandshakeError::Direction),
				Answer::WrongVersion => UnsupportedProtocolVersion(4),
				Answer::MissingHandshake => ExpectedExtFlags,
				Answer::ExpectedResponse => ExpectedHsResp,
			},
			_ => ConclusionExpected,
		};
		Ok(ConclusionStep::NotHandled(self, error))
	}
}

#[cfg(test)]
mod test;
