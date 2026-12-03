use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr};

use crate::Instant;

use ConnectError::*;
use ConnectState::*;
use ConnectionResult::*;
use rand::random;
use tracing::info;

use crate::{
	connection::Connection, options::StreamId, packet::*, protocol::handshake::Handshake, settings::ConnInitSettings,
};

use super::{
	ConclusionError, ConnectError, ConnectionReject, ConnectionResult,
	hsv5::{MIN_PACKET_SIZE, StartedInitiator, segment_size, start_hsv5_initiation},
};

#[derive(Clone)]
#[allow(
	clippy::large_enum_variant,
	reason = "short-lived and one per connection, so boxing buys nothing"
)]
enum ConnectState {
	Configured,
	/// keep induction packet around for retransmit
	InductionResponseWait(Packet),
	/// keep conclusion packet around for retransmit
	ConclusionResponseWait(Packet, StartedInitiator),
}

impl Default for ConnectState {
	fn default() -> Self {
		Self::new()
	}
}

impl ConnectState {
	pub(crate) fn new() -> ConnectState {
		Configured
	}
}

pub struct Connect {
	remote: SocketAddr,
	local_addr: IpAddr,
	init_settings: ConnInitSettings,
	state: ConnectState,
	streamid: Option<StreamId>,
	pub(crate) starting_send_seqnum: SeqNumber,
}

impl Connect {
	pub fn new(
		remote: SocketAddr,
		local_addr: IpAddr,
		init_settings: ConnInitSettings,
		streamid: Option<StreamId>,
	) -> Self {
		Connect {
			remote,
			local_addr,
			init_settings,
			state: ConnectState::new(),
			streamid,
			starting_send_seqnum: random(),
		}
	}

	fn on_start(&mut self) -> ConnectionResult {
		let packet = Packet::Control(ControlPacket {
			dest_sockid: SocketId(0),
			timestamp: TimeStamp::from_micros(0), // TODO: this is not zero in the reference implementation
			control_type: ControlTypes::Handshake(HandshakeControlInfo {
				init_seq_num: self.starting_send_seqnum,
				max_segment_size: self.init_settings.max_segment_size,
				max_flow_size: self.init_settings.max_flow_size,
				socket_id: self.init_settings.local_sockid,
				shake_type: ShakeType::Induction,
				peer_addr: self.local_addr,
				syn_cookie: 0,
				info: HandshakeVsInfo::V4(SocketType::Datagram),
			}),
		});
		self.state = InductionResponseWait(packet.clone());
		SendPacket((packet, self.remote))
	}

	pub(crate) fn wait_for_induction(
		&mut self,
		from: SocketAddr,
		timestamp: TimeStamp,
		info: HandshakeControlInfo,
		now: Instant,
	) -> ConnectionResult {
		match (info.shake_type, &info.info, from) {
			(ShakeType::Induction, HandshakeVsInfo::V5 { .. }, from) if from == self.remote => {
				let (hsv5, cm) =
					start_hsv5_initiation(self.init_settings.clone(), self.streamid.as_deref().cloned(), now);

				// send back a packet with the same syn cookie
				let packet = Packet::Control(ControlPacket {
					timestamp,
					dest_sockid: SocketId(0),
					control_type: ControlTypes::Handshake(HandshakeControlInfo {
						shake_type: ShakeType::Conclusion,
						socket_id: self.init_settings.local_sockid,
						info: hsv5,
						init_seq_num: self.starting_send_seqnum,
						..info
					}),
				});
				self.state = ConclusionResponseWait(packet.clone(), cm);
				SendPacket((packet, from))
			}
			(ShakeType::Induction, HandshakeVsInfo::V5 { .. }, from) => NotHandled(UnexpectedHost(self.remote, from)),
			(ShakeType::Induction, version, _) => NotHandled(UnsupportedProtocolVersion(version.version())),
			(_, _, _) => NotHandled(InductionExpected),
		}
	}

	fn wait_for_conclusion(
		&mut self,
		from: SocketAddr,
		now: Instant,
		info: HandshakeControlInfo,
		initiator: StartedInitiator,
	) -> ConnectionResult {
		match (info.shake_type, info.info.version(), from) {
			(ShakeType::Conclusion, 5, from) if from == self.remote => {
				if self.init_settings.max_flow_size.min(info.max_flow_size).0 == 0 {
					return Failure(std::io::Error::new(
						ErrorKind::ConnectionRefused,
						"listener negotiated a zero flight window",
					));
				}
				// A listener that answers with what this crate can't speak never will.
				let refused = match &info.info {
					HandshakeVsInfo::V5(HsV5Info {
						unsupported: Some(unsupported),
						..
					}) => Some(ConclusionError::Unsupported(*unsupported)),
					_ if segment_size(&self.init_settings, info.max_segment_size) < MIN_PACKET_SIZE => {
						Some(ConclusionError::PacketSizeTooSmall(info.max_segment_size))
					}
					_ if !initiator.accepts_key_material(&info.info) => Some(ConclusionError::Unsecure),
					_ => None,
				};
				if let Some(refused) = refused {
					return Failure(std::io::Error::new(ErrorKind::ConnectionRefused, refused));
				}

				let settings = match initiator.finish_hsv5_initiation(&info, from, now) {
					Ok(s) => s,
					Err(e @ ConnectError::IncompatibleMediaDirection) => {
						return Failure(std::io::Error::new(ErrorKind::ConnectionRefused, e));
					}
					Err(rr) => return NotHandled(rr),
				};

				// TODO: no handshake retransmit packet needed? is this right? Needs testing.
				Connected(
					None,
					Connection {
						settings,
						handshake: Handshake::Connector,
					},
				)
			}
			(ShakeType::Conclusion, 5, from) => NotHandled(UnexpectedHost(self.remote, from)),
			(ShakeType::Conclusion, version, _) => NotHandled(UnsupportedProtocolVersion(version)),
			(ShakeType::Rejection(rej), _, from) if from == self.remote => {
				Reject(None, ConnectionReject::Rejected(rej))
			}
			(ShakeType::Rejection(_), _, from) => NotHandled(UnexpectedHost(self.remote, from)),
			(ShakeType::Induction, _, _) => NoAction,
			(_, _, _) => NotHandled(ConclusionExpected),
		}
	}

	pub fn handle_packet(&mut self, packet: ReceivePacketResult, now: Instant) -> ConnectionResult {
		use ReceivePacketError::*;
		match packet {
			Ok((packet, _)) if packet.dest_sockid() != self.init_settings.local_sockid => NoAction,
			Ok((packet, from)) => match (self.state.clone(), packet) {
				(InductionResponseWait(_), Packet::Control(control)) => match control.control_type {
					ControlTypes::Handshake(shake) => self.wait_for_induction(from, control.timestamp, shake, now),
					_ => NotHandled(HandshakeExpected),
				},
				(ConclusionResponseWait(request, cm), Packet::Control(control)) => match control.control_type {
					ControlTypes::Handshake(shake) => {
						let Some(ControlPacket {
							control_type: ControlTypes::Handshake(sent),
							..
						}) = request.control()
						else {
							unreachable!()
						};
						// libsrt can rebuild a reply to a retry with a zero cookie.
						if (shake.syn_cookie != 0 && shake.syn_cookie != sent.syn_cookie)
							|| shake.init_seq_num != sent.init_seq_num
						{
							return NoAction;
						}
						self.wait_for_conclusion(from, now, shake, cm)
					}
					_ => NotHandled(HandshakeExpected),
				},
				(_, Packet::Data(data)) => NotHandled(ControlExpected(data)),
				(_, _) => NoAction,
			},
			Err(Io(error)) if error.kind() == ErrorKind::ConnectionReset => {
				info!("ConnectionReset received, listener may not have opened the port yet...");
				NoAction
			}
			Err(Io(error)) => Failure(error),

			Err(Parse(e)) => NotHandled(ConnectError::ParseFailed(e)),
		}
	}

	pub fn handle_tick(&mut self, _now: Instant) -> ConnectionResult {
		match &self.state {
			Configured => self.on_start(),
			InductionResponseWait(request_packet) => SendPacket((request_packet.clone(), self.remote)),
			ConclusionResponseWait(request_packet, _) => SendPacket((request_packet.clone(), self.remote)),
		}
	}
}

#[cfg(test)]
mod test {
	use std::time::Duration;

	use assert_matches::assert_matches;
	use rand::random;

	use crate::{
		options::{self, PacketCount, PacketSize},
		protocol::pending_connection::ConnectionReject,
	};

	use super::*;

	const TEST_SOCKID: SocketId = SocketId(7655);

	#[test]
	fn reject() {
		let mut c = test_connect(Some("#!::u=test".parse().unwrap()));
		c.handle_tick(Instant::ZERO);

		let first = Packet::Control(ControlPacket {
			timestamp: TimeStamp::from_micros(0),
			dest_sockid: TEST_SOCKID,
			control_type: ControlTypes::Handshake(HandshakeControlInfo {
				syn_cookie: 5554,
				socket_id: SocketId(5678),
				info: HandshakeVsInfo::V5(HsV5Info::default()),
				init_seq_num: random(),
				max_segment_size: PacketSize(8192),
				max_flow_size: PacketCount(1234),
				shake_type: ShakeType::Induction,
				peer_addr: [127, 0, 0, 1].into(),
			}),
		});

		let resp = c.handle_packet(Ok((first, test_remote())), Instant::ZERO);
		assert_matches!(
			resp,
			ConnectionResult::SendPacket((Packet::Control(ControlPacket {
				control_type: ControlTypes::Handshake(HandshakeControlInfo {
					shake_type: ShakeType::Conclusion,
					socket_id,
					syn_cookie: 5554,
					..
				}), ..
			}), _)) if socket_id == TEST_SOCKID
		);

		// send rejection
		let rejection = Packet::Control(ControlPacket {
			timestamp: TimeStamp::from_micros(0),
			dest_sockid: TEST_SOCKID,
			control_type: ControlTypes::Handshake(HandshakeControlInfo {
				init_seq_num: c.starting_send_seqnum,
				max_segment_size: PacketSize(8192),
				max_flow_size: PacketCount(1234),
				shake_type: ShakeType::Rejection(RejectReason::Server(ServerRejectReason::BadMode)),
				socket_id: SocketId(5678),
				syn_cookie: 5554,
				peer_addr: [127, 0, 0, 1].into(),
				info: HandshakeVsInfo::V5(HsV5Info::default()),
			}),
		});

		let resp = c.handle_packet(Ok((rejection, test_remote())), Instant::ZERO);
		assert_matches!(
			resp,
			ConnectionResult::Reject(
				_,
				ConnectionReject::Rejected(RejectReason::Server(ServerRejectReason::BadMode)),
			)
		);
	}

	fn test_remote() -> SocketAddr {
		([127, 0, 0, 1], 6666).into()
	}

	fn test_connect(sid: Option<StreamId>) -> Connect {
		Connect::new(
			test_remote(),
			[127, 0, 0, 1].into(),
			ConnInitSettings {
				local_sockid: TEST_SOCKID,
				send_latency: Duration::from_millis(20),
				recv_latency: Duration::from_millis(20),
				bandwidth: Default::default(),
				statistics_interval: Duration::from_secs(1),
				recv_buffer_size: options::PacketCount(8192),
				send_buffer_size: options::PacketCount(8192),
				max_segment_size: options::PacketSize(1500),
				max_payload_size: options::PacketSize(1456),
				max_flow_size: options::PacketCount(8192),
				peer_idle_timeout: Duration::from_secs(5),
				too_late_packet_drop: true,
				key_settings: None,
				key_refresh: Default::default(),
			},
			sid,
		)
	}
}
