use std::net::{IpAddr, SocketAddr};

use crate::Instant;

use ConnectError::*;
use rand::CryptoRng;

use crate::{
	access::RejectReason,
	connection::Opened,
	options::StreamId,
	packet::*,
	protocol::handshake::Handshake,
	rng::Rng,
	settings::{CipherSettings, ConnInitSettings},
};

use super::{
	ConnectError, HandshakeError,
	hsv5::{MIN_PACKET_SIZE, StartedInitiator, segment_size, start_hsv5_initiation},
};

/// Initial state before the induction packet has been sent.
#[derive(Debug)]
pub(crate) struct Configured;

/// Waiting for the listener's induction response; retains the induction packet for retransmission.
#[derive(Debug)]
pub(crate) struct InductionWait {
	cipher: Option<CipherSettings>,
	packet: Packet,
}

/// Waiting for the listener's conclusion response; retains the conclusion packet and HSv5 initiator.
#[derive(Debug)]
pub(crate) struct ConclusionWait {
	packet: ControlPacket,
	/// When the first conclusion was sent, which starts this side's clock.
	sent: Instant,
	syn_cookie: i32,
	init_seq_num: SeqNumber,
	initiator: StartedInitiator,
}

/// Outcome of feeding a received packet into [`Connect<InductionWait>::handle_packet`].
#[derive(Debug)]
#[expect(
	clippy::large_enum_variant,
	reason = "short-lived and one per connection, so boxing buys nothing"
)]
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
#[derive(Debug)]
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

impl<S> Connect<S> {
	fn transition<N>(self, state: N) -> Connect<N> {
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
}

impl Connect<Configured> {
	/// Configure a new caller handshake targeting `remote`, drawing its socket id, sequence
	/// numbers, and keys from `rng`.
	pub(crate) fn new(
		remote: SocketAddr,
		local_addr: IpAddr,
		init_settings: ConnInitSettings,
		streamid: Option<StreamId>,
		rng: &mut (impl CryptoRng + ?Sized),
	) -> Self {
		let mut rng = Rng::from_source(rng);
		Connect {
			remote,
			local_addr,
			init_settings,
			streamid,
			local_sockid: rng.random(),
			starting_send_seqnum: rng.random(),
			rng,
			state: Configured,
		}
	}

	/// Build the initial induction packet and advance to [`InductionWait`].
	pub(crate) fn start(mut self) -> (Connect<InductionWait>, Packet) {
		let packet = Packet::Control(ControlPacket {
			dest_sockid: SocketId(0),
			timestamp: TimeStamp::from_micros(0), // TODO: this is not zero in the reference implementation
			control_type: ControlTypes::Handshake(HandshakeControlInfo {
				init_seq_num: self.starting_send_seqnum,
				max_segment_size: self.init_settings.max_segment_size,
				max_flow_size: self.init_settings.max_flow_size,
				socket_id: self.local_sockid,
				shake_type: ShakeType::Induction,
				peer_addr: self.local_addr,
				syn_cookie: 0,
				info: HandshakeVsInfo::V4(SocketType::Datagram),
			}),
		});
		// Derive keys before the driver samples the conclusion timestamp. Otherwise
		// libsrt adds the derivation time to every media playout deadline.
		let cipher = self
			.init_settings
			.encryption
			.as_ref()
			.map(|ks| CipherSettings::new_random(ks, &self.init_settings.key_refresh, &mut self.rng));
		let next = self.transition(InductionWait {
			cipher,
			packet: packet.clone(),
		});
		(next, packet)
	}
}

impl Connect<InductionWait> {
	/// The induction packet to retransmit on timeout.
	pub(crate) fn retransmit(&self) -> Packet {
		self.state.packet.clone()
	}

	/// Take a packet from `from` while waiting for the listener's induction response.
	pub(crate) fn handle_packet(mut self, packet: Packet, from: SocketAddr, now: Instant) -> InductionStep {
		if packet.dest_sockid() != self.local_sockid {
			return InductionStep::Pending(self);
		}
		let control = match packet {
			Packet::Control(control) => control,
			Packet::Data(data) => return InductionStep::NotHandled(self, ControlExpected(data)),
		};
		let ControlTypes::Handshake(info) = control.control_type else {
			return InductionStep::NotHandled(self, HandshakeExpected);
		};
		match (info.shake_type, &info.info) {
			(ShakeType::Induction, HandshakeVsInfo::V5 { .. }) if from == self.remote => {
				let (hsv5, initiator) = start_hsv5_initiation(
					self.init_settings.clone(),
					self.streamid.as_deref().cloned(),
					now,
					self.state.cipher.take(),
				);
				let syn_cookie = info.syn_cookie;
				let init_seq_num = self.starting_send_seqnum;

				// Send back a packet with the same syn cookie, stamped on this side's clock,
				// which starts now: libsrt anchors every later timestamp at this one's
				// arrival, so echoing the listener's clock would skew its playout.
				let packet = ControlPacket {
					timestamp: TimeStamp::MIN,
					dest_sockid: SocketId(0),
					control_type: ControlTypes::Handshake(HandshakeControlInfo {
						shake_type: ShakeType::Conclusion,
						socket_id: self.local_sockid,
						info: hsv5,
						init_seq_num,
						..info
					}),
				};
				let next = self.transition(ConclusionWait {
					packet: packet.clone(),
					sent: now,
					syn_cookie,
					init_seq_num,
					initiator,
				});
				InductionStep::Concluding(next, Packet::Control(packet))
			}
			(ShakeType::Induction, HandshakeVsInfo::V5 { .. }) => {
				let expected = self.remote;
				InductionStep::NotHandled(self, UnexpectedHost(expected, from))
			}
			(ShakeType::Induction, version) => {
				InductionStep::NotHandled(self, UnsupportedProtocolVersion(version.version()))
			}
			_ => InductionStep::NotHandled(self, InductionExpected),
		}
	}
}

impl Connect<ConclusionWait> {
	/// The conclusion packet to retransmit on timeout at `now`.
	///
	/// It is stamped with the time since the first conclusion was sent: libsrt anchors the
	/// caller's clock at the arrival of whichever conclusion reaches it, so a retransmission
	/// stamped 0 would delay the caller's playout by however late it arrived.
	pub(crate) fn retransmit(&self, now: Instant) -> Packet {
		let mut packet = self.state.packet.clone();
		packet.timestamp = packet.timestamp + now.saturating_duration_since(self.state.sent);
		Packet::Control(packet)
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
		Ok(match packet {
			Packet::Control(control) => match control.control_type {
				ControlTypes::Handshake(shake) => {
					let ts = control.timestamp;
					// libsrt can rebuild a reply to a retry with a zero cookie.
					if (shake.syn_cookie != 0 && shake.syn_cookie != self.state.syn_cookie)
						|| shake.init_seq_num != self.state.init_seq_num
					{
						return Ok(ConclusionStep::Pending(self));
					}
					match (shake.shake_type, shake.info.version(), from) {
						(ShakeType::Conclusion, 5, from) if from == self.remote => {
							if self.init_settings.max_flow_size.min(shake.max_flow_size).0 == 0 {
								return Err(HandshakeError::FlowWindow);
							}
							// A listener that answers with what this crate can't speak never will.
							match &shake.info {
								// Discard a malformed response like any other parse error.
								HandshakeVsInfo::V5(HsV5Info {
									oversized_sid: true, ..
								}) => {
									return Ok(ConclusionStep::Pending(self));
								}
								HandshakeVsInfo::V5(HsV5Info {
									unsupported: Some(unsupported),
									..
								}) => return Err(HandshakeError::Unsupported(*unsupported)),
								_ if segment_size(&self.init_settings, shake.max_segment_size) < MIN_PACKET_SIZE => {
									return Err(HandshakeError::PacketSize(shake.max_segment_size.0));
								}
								_ if !self.state.initiator.accepts_key_material(&shake.info) => {
									return Err(HandshakeError::Encryption);
								}
								_ => {}
							}

							let Self {
								remote,
								local_addr,
								init_settings,
								streamid,
								local_sockid,
								starting_send_seqnum,
								rng,
								state:
									ConclusionWait {
										packet,
										sent,
										syn_cookie,
										init_seq_num,
										initiator,
									},
							} = self;
							let (settings, cipher) =
								match initiator.finish_hsv5_initiation(&shake, from, local_sockid, now, ts) {
									Ok(s) => s,
									Err((_, ConnectError::IncompatibleMediaDirection)) => {
										return Err(HandshakeError::Direction);
									}
									Err((initiator, rr)) => {
										return Ok(ConclusionStep::NotHandled(
											Connect {
												remote,
												local_addr,
												init_settings,
												streamid,
												local_sockid,
												starting_send_seqnum,
												rng,
												state: ConclusionWait {
													packet,
													sent,
													syn_cookie,
													init_seq_num,
													initiator,
												},
											},
											rr,
										));
									}
								};

							ConclusionStep::Connected(Opened {
								settings,
								cipher,
								handshake: Handshake::Connector,
							})
						}
						(ShakeType::Conclusion, 5, from) => {
							let expected = self.remote;
							ConclusionStep::NotHandled(self, UnexpectedHost(expected, from))
						}
						(ShakeType::Conclusion, version, _) => {
							ConclusionStep::NotHandled(self, UnsupportedProtocolVersion(version))
						}
						(ShakeType::Rejection(rej), _, from) if from == self.remote => ConclusionStep::Refused(rej),
						(ShakeType::Rejection(_), _, from) => {
							let expected = self.remote;
							ConclusionStep::NotHandled(self, UnexpectedHost(expected, from))
						}
						(ShakeType::Induction, _, _) => ConclusionStep::Pending(self),
						(_, _, _) => ConclusionStep::NotHandled(self, ConclusionExpected),
					}
				}
				_ => ConclusionStep::NotHandled(self, HandshakeExpected),
			},
			Packet::Data(data) => ConclusionStep::NotHandled(self, ControlExpected(data)),
		})
	}
}

#[cfg(test)]
mod test;
