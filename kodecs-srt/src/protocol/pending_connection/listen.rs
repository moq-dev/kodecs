use std::{convert::TryInto, net::SocketAddr};

use crate::Instant;

use crate::{packet::*, protocol::handshake::Handshake, settings::*};

use super::{
	AccessControlRequest, AccessControlResponse, ConnectError, Connection, ConnectionReject, ConnectionResult,
	hsv5::GenHsv5Result, hsv5::gen_access_control_response, hsv5::segment_size,
};

use ConnectionResult::*;
use ListenState::*;

#[derive(Debug)]
pub(crate) struct Listen {
	init_settings: ConnInitSettings,
	state: ListenState,
	enable_access_control: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct ConclusionWaitState {
	from: SocketAddr,
	cookie: i32,
	induction_response: Packet,
}

#[derive(Clone, Debug)]
#[allow(
	clippy::large_enum_variant,
	reason = "short-lived and one per connection, so boxing buys nothing"
)]
enum ListenState {
	ConclusionWait(ConclusionWaitState),
	/// Waiting on access control for a conclusion that arrived at the `Instant`.
	AccessControlRequested(ConclusionWaitState, TimeStamp, HandshakeControlInfo, HsV5Info, Instant),
}

/// The answer to an induction from `shake`: upgrade it to HSv5 and hand back `cookie`.
pub(crate) fn induction_response(
	settings: &ConnInitSettings,
	timestamp: TimeStamp,
	shake: HandshakeControlInfo,
	cookie: i32,
) -> Packet {
	Packet::Control(ControlPacket {
		timestamp,
		dest_sockid: shake.socket_id,
		control_type: ControlTypes::Handshake(HandshakeControlInfo {
			syn_cookie: cookie,
			socket_id: settings.local_sockid,
			max_segment_size: segment_size(settings, shake.max_segment_size),
			max_flow_size: settings.max_flow_size.min(shake.max_flow_size),
			info: HandshakeVsInfo::V5(HsV5Info::default()),
			..shake
		}),
	})
}

impl Listen {
	/// A listener that has already answered an induction from `from` with `induction_response`,
	/// carrying `cookie`, and now waits for the conclusion.
	pub(crate) fn concluding(
		init_settings: ConnInitSettings,
		enable_access_control: bool,
		from: SocketAddr,
		cookie: i32,
		induction_response: Packet,
	) -> Listen {
		Listen {
			state: ConclusionWait(ConclusionWaitState {
				from,
				cookie,
				induction_response,
			}),
			init_settings,
			enable_access_control,
		}
	}

	pub(crate) fn handle_packet(&mut self, now: Instant, packet: ReceivePacketResult) -> ConnectionResult {
		use ReceivePacketError::*;
		match packet {
			Ok((packet, from)) => match packet {
				Packet::Control(control) => self.handle_control_packets(now, from, control),
				Packet::Data(data) => NotHandled(ConnectError::ControlExpected(data)),
			},
			Err(Io(error)) => Failure(error),
			Err(Parse(e)) => NotHandled(ConnectError::ParseFailed(e)),
		}
	}

	/// The connection's clock starts when the conclusion arrived.
	pub(crate) fn handle_access_control_response(&mut self, response: AccessControlResponse) -> ConnectionResult {
		match self.state.clone() {
			// TODO: something other than ExpectedHsReq
			ConclusionWait(_) => NotHandled(ConnectError::ExpectedHsReq),
			AccessControlRequested(state, timestamp, shake, info, arrived) => {
				use AccessControlResponse::*;
				match response {
					Accepted(key_settings) => {
						self.accept_connection(arrived, &state, timestamp, shake, info, key_settings)
					}
					Rejected(rr) => self.make_rejection(&shake, state.from, timestamp, ConnectionReject::Rejecting(rr)),
					Dropped => self.make_rejection(
						&shake,
						state.from,
						timestamp,
						ConnectionReject::Rejecting(RejectReason::Core(CoreRejectReason::Peer)),
					),
				}
			}
		}
	}

	fn handle_control_packets(&mut self, now: Instant, from: SocketAddr, control: ControlPacket) -> ConnectionResult {
		match (self.state.clone(), control.control_type) {
			(ConclusionWait(state), ControlTypes::Handshake(shake)) => {
				self.wait_for_conclusion(now, from, control.timestamp, state, shake)
			}
			(AccessControlRequested(..), _) => NotHandled(ConnectError::ExpectedAccessControlResponse),
			(ConclusionWait(_), _) => NotHandled(ConnectError::HandshakeExpected),
		}
	}

	fn wait_for_conclusion(
		&mut self,
		now: Instant,
		from: SocketAddr,
		timestamp: TimeStamp,
		state: ConclusionWaitState,
		shake: HandshakeControlInfo,
	) -> ConnectionResult {
		// https://tools.ietf.org/html/draft-gg-udt-03#page-10
		// The server, when receiving a handshake packet and the correct cookie,
		// compares the packet size and maximum window size with its own values
		// and set its own values as the smaller ones. The result values are
		// also sent back to the client by a response handshake packet, together
		// with the server's version and initial sequence number. The server is
		// ready for sending/receiving data right after this step is finished.
		// However, it must send back response packet as long as it receives any
		// further handshakes from the same client.

		const VERSION_5: u32 = 5;

		match (shake.shake_type, shake.info.version(), shake.syn_cookie) {
			(ShakeType::Induction, _, _) => SendPacket((state.induction_response, from)),
			// first induction received, wait for response (with cookie)
			(ShakeType::Conclusion, VERSION_5, syn_cookie) if syn_cookie == state.cookie => {
				let incoming = match &shake.info {
					HandshakeVsInfo::V5(hs) => hs,
					_ => {
						let r = ConnectionReject::Rejecting(
							// TODO: this error is technically reserved for access control handlers, as the ref impl supports hsv4+5, while we only support 5
							ServerRejectReason::Version.into(),
						);
						return self.make_rejection(&shake, from, timestamp, r);
					}
				}
				.clone();

				// Refuse what this crate can't serve before asking access control about it.
				if let Some(unsupported) = incoming.unsupported {
					let r = ConnectionReject::Rejecting(unsupported.reject_reason());
					return self.make_rejection(&shake, from, timestamp, r);
				}

				if self.enable_access_control {
					self.request_access(now, from, timestamp, state, shake, incoming)
				} else {
					self.accept_connection(now, &state, timestamp, shake, incoming, None)
				}
			}
			(ShakeType::Conclusion, VERSION_5, syn_cookie) => {
				NotHandled(ConnectError::InvalidHandshakeCookie(state.cookie, syn_cookie))
			}
			(ShakeType::Conclusion, version, _) => NotHandled(ConnectError::UnsupportedProtocolVersion(version)),
			(_, _, _) => NotHandled(ConnectError::ConclusionExpected),
		}
	}

	fn request_access(
		&mut self,
		now: Instant,
		remote: SocketAddr,
		timestamp: TimeStamp,
		state: ConclusionWaitState,
		shake: HandshakeControlInfo,
		incoming: HsV5Info,
	) -> ConnectionResult {
		let Ok(stream_id) = incoming.sid.clone().map(TryInto::try_into).transpose() else {
			return self.make_rejection(
				&shake,
				remote,
				timestamp,
				ConnectionReject::Rejecting(CoreRejectReason::Rogue.into()),
			);
		};
		let remote_socket_id = shake.socket_id;

		self.state = AccessControlRequested(state, timestamp, shake, incoming, now);

		RequestAccess(AccessControlRequest {
			local_socket_id: self.init_settings.local_sockid,
			remote,
			remote_socket_id,
			stream_id,
		})
	}

	fn accept_connection(
		&mut self,
		now: Instant,
		state: &ConclusionWaitState,
		timestamp: TimeStamp,
		shake: HandshakeControlInfo,
		info: HsV5Info,
		key_settings: Option<KeySettings>,
	) -> ConnectionResult {
		let response = gen_access_control_response(
			now,
			&mut self.init_settings,
			state.from,
			shake.clone(),
			info,
			key_settings,
		);
		let (hsv5, settings) = match response {
			GenHsv5Result::Accept(h, c) => (h, c),
			GenHsv5Result::Reject(r) => {
				return self.make_rejection(&shake, state.from, timestamp, r);
			}
		};

		let resp_handshake = ControlPacket {
			timestamp,
			dest_sockid: shake.socket_id,
			control_type: ControlTypes::Handshake(HandshakeControlInfo {
				syn_cookie: state.cookie,
				socket_id: self.init_settings.local_sockid,
				max_segment_size: segment_size(&self.init_settings, shake.max_segment_size),
				max_flow_size: settings.max_flow_size,
				info: hsv5,
				shake_type: ShakeType::Conclusion,
				..shake // TODO: this will pass peer wrong
			}),
		};

		// finish the connection
		Connected(
			Some((resp_handshake.clone().into(), state.from)),
			Connection {
				settings,
				handshake: Handshake::Listener(resp_handshake.control_type),
			},
		)
	}

	fn make_rejection(
		&mut self,
		response_to: &HandshakeControlInfo,
		from: SocketAddr,
		timestamp: TimeStamp,
		r: ConnectionReject,
	) -> ConnectionResult {
		let mut shake = HandshakeControlInfo {
			shake_type: ShakeType::Rejection(r.reason()),
			socket_id: self.init_settings.local_sockid,
			..response_to.clone()
		};
		// What was refused is only ever parsed, never sent.
		if let HandshakeVsInfo::V5(info) = &mut shake.info {
			info.unsupported = None;
		}
		Reject(
			Some((
				ControlPacket {
					timestamp,
					dest_sockid: response_to.socket_id,
					control_type: ControlTypes::Handshake(shake),
				}
				.into(),
				from,
			)),
			r,
		)
	}
}

#[cfg(test)]
mod test {
	use std::{
		net::{IpAddr, Ipv4Addr},
		time::Duration,
	};

	use assert_matches::assert_matches;
	use bytes::Bytes;
	use rand::random;

	use crate::options::*;

	use super::*;

	fn conn_addr() -> SocketAddr {
		SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)), 8765)
	}

	const COOKIE: i32 = 0x1234_5678;

	/// A listener that answered `test_induction` with `COOKIE`, with access control on or off.
	fn listen(access_control: bool) -> Listen {
		let settings = ConnInitSettings::default();
		let response = induction_response(&settings, TimeStamp::from_micros(0), test_induction(), COOKIE);
		Listen::concluding(settings, access_control, conn_addr(), COOKIE, response)
	}

	fn test_listen() -> Listen {
		listen(false)
	}

	fn test_induction() -> HandshakeControlInfo {
		HandshakeControlInfo {
			init_seq_num: random(),
			max_segment_size: PacketSize(1316),
			max_flow_size: PacketCount(256_000),
			shake_type: ShakeType::Induction,
			socket_id: random(),
			syn_cookie: 0,
			peer_addr: IpAddr::from([127, 0, 0, 1]),
			info: HandshakeVsInfo::V5(HsV5Info::default()),
		}
	}

	fn test_conclusion() -> HandshakeControlInfo {
		HandshakeControlInfo {
			init_seq_num: random(),
			max_segment_size: PacketSize(1316),
			max_flow_size: PacketCount(256_000),
			shake_type: ShakeType::Conclusion,
			socket_id: random(),
			syn_cookie: COOKIE,
			peer_addr: IpAddr::from([127, 0, 0, 1]),
			info: HandshakeVsInfo::V5(HsV5Info {
				ext_hs: Some(SrtControlPacket::HandshakeRequest(SrtHandshake {
					version: SrtVersion::CURRENT,
					flags: SrtShakeFlags::SUPPORTED,
					send_latency: Duration::from_secs(1),
					recv_latency: Duration::from_secs(2),
				})),
				..Default::default()
			}),
		}
	}

	fn build_hs_pack(i: HandshakeControlInfo) -> Packet {
		Packet::Control(ControlPacket {
			timestamp: TimeStamp::from_micros(0),
			dest_sockid: random(),
			control_type: ControlTypes::Handshake(i),
		})
	}

	#[test]
	fn correct() {
		let mut l = test_listen();

		let resp = l.handle_packet(Instant::ZERO, Ok((build_hs_pack(test_conclusion()), conn_addr())));
		// make sure it returns hs_ext
		assert_matches!(
			resp,
			Connected(
				Some(_),
				Connection {
					handshake: Handshake::Listener(ControlTypes::Handshake(HandshakeControlInfo {
						info: HandshakeVsInfo::V5(HsV5Info { ext_hs: Some(_), .. }),
						..
					})),
					..
				},
			)
		);
	}

	#[test]
	fn send_data_packet() {
		let mut l = test_listen();

		let dp = DataPacket {
			seq_number: random(),
			message_loc: PacketLocation::ONLY,
			in_order_delivery: false,
			encryption: DataEncryption::None,
			retransmitted: false,
			message_number: random(),
			timestamp: TimeStamp::from_micros(0),
			dest_sockid: random(),
			payload: Bytes::from(&b"asdf"[..]),
		};
		assert_matches!(
			l.handle_packet(Instant::ZERO, Ok(( Packet::Data(dp.clone()), conn_addr()))),
			NotHandled(ConnectError::ControlExpected(d)) if d == dp
		);
	}

	#[test]
	fn send_ack2() {
		let mut l = test_listen();

		let a2 = ControlTypes::Ack2(FullAckSeqNumber::new(random::<u32>() + 1).unwrap());
		assert_matches!(
			l.handle_packet(
				Instant::ZERO,
				Ok((
					Packet::Control(ControlPacket {
						timestamp: TimeStamp::from_micros(0),
						dest_sockid: random(),
						control_type: a2.clone()
					}),
					conn_addr()
				)),
			),
			NotHandled(ConnectError::HandshakeExpected)
		);
	}

	#[test]
	fn send_induction_twice() {
		let mut l = test_listen();

		// send a rendezvous handshake after an induction

		let mut shake = test_induction();
		shake.shake_type = ShakeType::Waveahand;
		assert_matches!(
			l.handle_packet(Instant::ZERO, Ok((build_hs_pack(shake.clone()), conn_addr()))),
			NotHandled(ConnectError::ConclusionExpected)
		)
	}

	#[test]
	fn send_v4_conclusion() {
		let mut l = test_listen();

		let mut c = test_conclusion();
		c.info = HandshakeVsInfo::V4(SocketType::Datagram);

		let resp = l.handle_packet(Instant::ZERO, Ok((build_hs_pack(c), conn_addr())));

		assert_matches!(resp, NotHandled(ConnectError::UnsupportedProtocolVersion(4)));
	}

	/// A conclusion without a handshake request is refused, as libsrt does, even once access
	/// control has accepted it, so every answer ends the handshake.
	#[test]
	fn send_no_ext_hs_conclusion() {
		let mut c = test_conclusion();
		c.info = HandshakeVsInfo::V5(HsV5Info::default());
		let rogue = |resp| {
			assert_matches!(
				resp,
				Reject(
					Some(_),
					ConnectionReject::Rejecting(RejectReason::Core(CoreRejectReason::Rogue))
				)
			)
		};

		let mut l = test_listen();
		rogue(l.handle_packet(Instant::ZERO, Ok((build_hs_pack(c.clone()), conn_addr()))));

		let mut l = listen(true);
		let resp = l.handle_packet(Instant::ZERO, Ok((build_hs_pack(c), conn_addr())));
		assert_matches!(resp, RequestAccess(_));
		rogue(l.handle_access_control_response(AccessControlResponse::Accepted(None)));
	}

	#[test]
	fn reject() {
		let mut l = listen(true);

		let resp = l.handle_packet(Instant::ZERO, Ok((build_hs_pack(test_conclusion()), conn_addr())));
		assert_matches!(resp, RequestAccess(_));

		let resp = l.handle_access_control_response(AccessControlResponse::Rejected(RejectReason::Server(
			ServerRejectReason::Overload,
		)));
		assert_matches!(
			resp,
			Reject(
				_,
				ConnectionReject::Rejecting(RejectReason::Server(ServerRejectReason::Overload)),
			)
		);
	}

	#[test]
	fn refuses_unsupported_features_before_access_control() {
		let mut l = listen(true);

		let shake = HandshakeControlInfo {
			info: HandshakeVsInfo::V5(HsV5Info {
				unsupported: Some(Unsupported::Filter),
				..v5(test_conclusion())
			}),
			..test_conclusion()
		};

		let resp = l.handle_packet(Instant::ZERO, Ok((build_hs_pack(shake), conn_addr())));
		assert_matches!(
			resp,
			Reject(
				Some(_),
				ConnectionReject::Rejecting(RejectReason::Core(CoreRejectReason::Filter))
			)
		);
	}

	fn v5(shake: HandshakeControlInfo) -> HsV5Info {
		match shake.info {
			HandshakeVsInfo::V5(info) => info,
			HandshakeVsInfo::V4(_) => unreachable!(),
		}
	}

	fn key_settings(passphrase: &str, key_size: KeySize) -> KeySettings {
		KeySettings {
			direction: MediaDirection::Receive,
			key_size,
			passphrase: Passphrase::try_from(passphrase.to_string()).unwrap(),
		}
	}

	/// A conclusion carrying `ext_km`, answered by access control with `accepted`.
	fn conclude_with_keys(ext_km: Option<SrtControlPacket>, accepted: Option<KeySettings>) -> ConnectionResult {
		let mut l = listen(true);
		let shake = HandshakeControlInfo {
			info: HandshakeVsInfo::V5(HsV5Info {
				ext_km,
				..v5(test_conclusion())
			}),
			..test_conclusion()
		};
		let resp = l.handle_packet(Instant::ZERO, Ok((build_hs_pack(shake), conn_addr())));
		assert_matches!(resp, RequestAccess(_));
		l.handle_access_control_response(AccessControlResponse::Accepted(accepted))
	}

	fn key_material(passphrase: &str, key_size: KeySize) -> KeyingMaterialMessage {
		CipherSettings::new_random(&key_settings(passphrase, key_size), &Default::default())
			.wrap_keying_material()
			.unwrap()
	}

	/// Every key material mismatch a caller can send is refused with libsrt's reason, where
	/// srt-protocol panicked.
	#[test]
	fn refuses_mismatched_key_material() {
		let unsecure = |resp| {
			assert_matches!(
				resp,
				Reject(
					Some(_),
					ConnectionReject::Rejecting(RejectReason::Core(CoreRejectReason::Unsecure))
				)
			)
		};
		let request = || {
			Some(SrtControlPacket::KeyRefreshRequest(Box::new(key_material(
				"passphrase1",
				KeySize::AES128,
			))))
		};
		let pass = || Some(key_settings("passphrase1", KeySize::AES128));

		// Keys for a listener without a passphrase.
		unsecure(conclude_with_keys(request(), None));
		// A response in place of a request.
		unsecure(conclude_with_keys(
			Some(SrtControlPacket::KeyRefreshResponse(Box::new(key_material(
				"passphrase1",
				KeySize::AES128,
			)))),
			pass(),
		));
		// No keys for a listener with a passphrase.
		unsecure(conclude_with_keys(None, pass()));

		// The wrong passphrase.
		assert_matches!(
			conclude_with_keys(request(), Some(key_settings("passphrase2", KeySize::AES128))),
			Reject(
				Some(_),
				ConnectionReject::Rejecting(RejectReason::Core(CoreRejectReason::BadSecret))
			)
		);
	}

	/// The listener keys at the caller's size whatever its own, as libsrt's responder does, and
	/// echoes the key material back.
	#[test]
	fn accepts_the_callers_key_size() {
		let km = key_material("passphrase1", KeySize::AES128);
		let resp = conclude_with_keys(
			Some(SrtControlPacket::KeyRefreshRequest(Box::new(km.clone()))),
			Some(key_settings("passphrase1", KeySize::AES256)),
		);
		let Connected(Some((Packet::Control(response), _)), connection) = resp else {
			panic!("expected a connection, got {resp:?}");
		};
		let cipher = connection.settings.cipher.expect("an encrypted connection");
		assert_eq!(cipher.stream_keys.key_size(), KeySize::AES128);
		let ControlTypes::Handshake(response) = response.control_type else {
			panic!("expected a handshake");
		};
		let info = v5(response);
		assert_eq!(info.key_size, KeySize::AES128);
		assert_eq!(info.ext_km, Some(SrtControlPacket::KeyRefreshResponse(Box::new(km))));
	}

	#[test]
	fn refuses_a_tiny_packet_size() {
		let mut l = listen(false);

		let shake = HandshakeControlInfo {
			max_segment_size: PacketSize(0),
			..test_conclusion()
		};

		let resp = l.handle_packet(Instant::ZERO, Ok((build_hs_pack(shake), conn_addr())));
		assert_matches!(
			resp,
			Reject(
				Some(_),
				ConnectionReject::Rejecting(RejectReason::Core(CoreRejectReason::Rogue))
			)
		);
	}
}
