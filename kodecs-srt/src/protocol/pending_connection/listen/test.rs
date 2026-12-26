use crate::assert_matches;
use std::{
	net::{IpAddr, Ipv4Addr},
	time::Duration,
};

use crate::rng::test_rng;
use bytes::Bytes;

use crate::{
	Connection,
	options::*,
	settings::CipherSettings,
	tests::peer::{first_media_timestamp, parse, transmit},
};

use super::*;

fn conn_addr() -> SocketAddr {
	SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)), 8765)
}

const COOKIE: i32 = 0x1234_5678;
const SOCKID: SocketId = SocketId(0x5eed);

fn random<T>() -> T
where
	rand::distr::StandardUniform: rand::distr::Distribution<T>,
{
	test_rng().random()
}

/// A listener that answered an induction with `COOKIE`.
fn listen() -> Listen<ConclusionWait> {
	Listen::concluding(ConnInitSettings::default(), SOCKID, test_rng(), conn_addr(), COOKIE)
}

/// A caller that sent `shake`, waiting for access control.
fn ask(now: Instant, shake: HandshakeControlInfo) -> Listen<AccessControlWait> {
	let ListenPacketOutcome::RequestAccess(listen, _) = listen().handle_packet(now, build_hs_pack(shake)) else {
		panic!("expected RequestAccess");
	};
	*listen
}

/// What becomes of a caller that sent `shake`, once access control accepts it under `encryption`:
/// a connection, or the reason it is told.
fn conclude(shake: HandshakeControlInfo, encryption: Option<Encryption>) -> Result<Opened, RejectReason> {
	ask(Instant::ZERO, shake)
		.accept(encryption)
		.map_err(|(packet, reason)| {
			assert_eq!(refusal(*packet), reason);
			reason
		})
}

/// The reason `packet` refuses its caller for, with none of the caller's extensions.
fn refusal(packet: Packet) -> RejectReason {
	let shake = shake(packet);
	assert_eq!(shake.info, HandshakeVsInfo::V5(HsV5Info::default()));
	match shake.shake_type {
		ShakeType::Rejection(reason) => reason,
		shake => panic!("expected a rejection, got {shake:?}"),
	}
}

fn shake(packet: Packet) -> HandshakeControlInfo {
	match packet {
		Packet::Control(ControlPacket {
			control_type: ControlTypes::Handshake(shake),
			..
		}) => shake,
		packet => panic!("expected a handshake, got {packet:?}"),
	}
}

/// The response `opened` sends its caller first.
fn response(opened: Opened) -> Packet {
	let mut connection = Connection::opened(Instant::ZERO, None, opened);
	parse(&transmit(&mut connection, Instant::ZERO).expect("the response"))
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
	let opened = conclude(test_conclusion(), None).unwrap();
	// make sure it returns hs_ext
	assert_matches!(
		v5(shake(response(opened))),
		HsV5Info {
			ext_hs: Some(SrtControlPacket::HandshakeResponse(_)),
			..
		}
	);
}

/// The response carries the listener's own clock rather than echoing the caller's: libsrt
/// anchors the listener's timestamps at the response's arrival minus its timestamp, so a
/// packet sent a second after the response is stamped a second after it.
///
/// It is stamped as it leaves, not when the request arrived: a stamp from the arrival would have
/// libsrt anchor the listener's clock too late by the verdict's wait, so a slow verdict would delay
/// its playout by that wait.
#[test]
fn response_carries_the_listeners_clock() {
	let arrived = Instant::from_elapsed(Duration::from_secs(3));
	for wait in [Duration::ZERO, Duration::from_secs(1)] {
		let request = Packet::Control(ControlPacket {
			timestamp: TimeStamp::from_micros(7_000_000),
			dest_sockid: random(),
			control_type: ControlTypes::Handshake(test_conclusion()),
		});
		let ListenPacketOutcome::RequestAccess(listen, _) = listen().handle_packet(arrived, request) else {
			panic!("expected RequestAccess");
		};
		let verdict = arrived.saturating_add(wait);
		let mut connection = Connection::opened(verdict, None, listen.accept(None).unwrap());
		let sent = verdict.saturating_add(wait);
		let Packet::Control(response) = parse(&transmit(&mut connection, sent).unwrap()) else {
			panic!("the response is a control packet");
		};
		let later = sent.saturating_add(Duration::from_secs(1));
		assert_eq!(
			first_media_timestamp(&mut connection, later),
			response.timestamp + Duration::from_secs(1)
		);
	}
}

#[test]
fn send_data_packet() {
	let l = listen();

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
		l.handle_packet(Instant::ZERO, Packet::Data(dp.clone())),
		ListenPacketOutcome::NotHandled(ConnectError::ControlExpected(d)) if d == dp
	);
}

#[test]
fn send_ack2() {
	let l = listen();

	let a2 = ControlTypes::Ack2(FullAckSeqNumber::INITIAL);
	assert_matches!(
		l.handle_packet(
			Instant::ZERO,
			Packet::Control(ControlPacket {
				timestamp: TimeStamp::from_micros(0),
				dest_sockid: random(),
				control_type: a2.clone()
			}),
		),
		ListenPacketOutcome::NotHandled(ConnectError::HandshakeExpected)
	);
}

#[test]
fn send_rendezvous() {
	let shake = HandshakeControlInfo {
		shake_type: ShakeType::Waveahand,
		..test_conclusion()
	};
	assert_matches!(
		listen().handle_packet(Instant::ZERO, build_hs_pack(shake)),
		ListenPacketOutcome::NotHandled(ConnectError::ConclusionExpected)
	)
}

#[test]
fn send_v4_conclusion() {
	let l = listen();

	let mut c = test_conclusion();
	c.info = HandshakeVsInfo::V4(SocketType::Datagram);

	let resp = l.handle_packet(Instant::ZERO, build_hs_pack(c));

	assert_matches!(
		resp,
		ListenPacketOutcome::NotHandled(ConnectError::UnsupportedProtocolVersion(4))
	);
}

/// A conclusion without a handshake request is refused, as libsrt does, even once access
/// control has accepted it, so every answer ends the handshake.
#[test]
fn send_no_ext_hs_conclusion() {
	let mut c = test_conclusion();
	c.info = HandshakeVsInfo::V5(HsV5Info::default());
	assert_eq!(conclude(c, None), Err(CoreRejectReason::Rogue.into()));
}

#[test]
fn reject() {
	let reason = ServerRejectReason::Overload.into();
	let rejected = ask(Instant::ZERO, test_conclusion()).reject(reason);
	assert_eq!(refusal(rejected), reason);
}

/// A conclusion this crate can't serve is refused before access control hears of it.
#[test]
fn refuses_before_access_control() {
	let filter = HsV5Info {
		unsupported: Some(Unsupported::Filter),
		..v5(test_conclusion())
	};
	let long_stream_id = HsV5Info {
		sid: Some("x".repeat(1000)),
		..v5(test_conclusion())
	};
	for (info, reason) in [
		(filter, CoreRejectReason::Filter),
		(long_stream_id, CoreRejectReason::Rogue),
	] {
		let shake = HandshakeControlInfo {
			info: HandshakeVsInfo::V5(info),
			..test_conclusion()
		};
		let mut request = build_hs_pack(shake);
		if reason == CoreRejectReason::Rogue {
			let mut wire = Vec::new();
			request.serialize(&mut wire);
			request = parse(&wire);
		}
		let ListenPacketOutcome::Reject(packet) = listen().handle_packet(Instant::ZERO, request) else {
			panic!("expected a refusal");
		};
		assert_eq!(refusal(packet), reason.into());
	}
}

fn v5(shake: HandshakeControlInfo) -> HsV5Info {
	match shake.info {
		HandshakeVsInfo::V5(info) => info,
		HandshakeVsInfo::V4(_) => unreachable!(),
	}
}

fn encryption(passphrase: &str, key_size: KeySize) -> Encryption {
	Encryption {
		direction: MediaDirection::Receive,
		key_size,
		passphrase: Passphrase::try_from(passphrase.to_string()).unwrap(),
	}
}

/// A conclusion carrying `ext_km`, answered by access control with `accepted`.
fn conclude_with_keys(ext_km: Option<SrtControlPacket>, accepted: Option<Encryption>) -> Result<Opened, RejectReason> {
	let shake = HandshakeControlInfo {
		info: HandshakeVsInfo::V5(HsV5Info {
			ext_km,
			..v5(test_conclusion())
		}),
		..test_conclusion()
	};
	conclude(shake, accepted)
}

fn key_material(passphrase: &str, key_size: KeySize) -> KeyingMaterialMessage {
	CipherSettings::new_random(&encryption(passphrase, key_size), &Default::default(), &mut test_rng())
		.wrap_keying_material()
		.unwrap()
}

/// Every key material mismatch a caller can send is refused with libsrt's reason, where
/// srt-protocol panicked.
#[test]
fn refuses_mismatched_key_material() {
	let unsecure = |resp| assert_eq!(resp, Err(CoreRejectReason::Unsecure.into()));
	let request = || {
		Some(SrtControlPacket::KeyRefreshRequest(Box::new(key_material(
			"passphrase1",
			KeySize::AES128,
		))))
	};
	let pass = || Some(encryption("passphrase1", KeySize::AES128));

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
	assert_eq!(
		conclude_with_keys(request(), Some(encryption("passphrase2", KeySize::AES128))),
		Err(CoreRejectReason::BadSecret.into())
	);
}

/// The key material determines the negotiated size even if the header disagrees.
#[test]
fn enforces_the_listener_minimum() {
	use KeySize::*;
	let km = key_material("passphrase1", AES128);
	let shake = HandshakeControlInfo {
		info: HandshakeVsInfo::V5(HsV5Info {
			key_size: AES256,
			ext_km: Some(SrtControlPacket::KeyRefreshRequest(Box::new(km))),
			..v5(test_conclusion())
		}),
		..test_conclusion()
	};
	for pass in ["passphrase1", "passphrase2"] {
		assert_eq!(
			conclude(shake.clone(), Some(encryption(pass, AES256))),
			Err(CoreRejectReason::Unsecure.into())
		);
	}
}

/// An unspecified minimum accepts the caller's key size and echoes the key material.
#[test]
fn accepts_the_callers_key_size() {
	let km = key_material("passphrase1", KeySize::AES128);
	let resp = conclude_with_keys(
		Some(SrtControlPacket::KeyRefreshRequest(Box::new(km.clone()))),
		Some(encryption("passphrase1", KeySize::Unspecified)),
	);
	let opened = resp.expect("a connection");
	let cipher = opened.cipher.as_ref().expect("an encrypted connection");
	assert_eq!(cipher.stream_keys.key_size(), KeySize::AES128);
	let info = v5(shake(response(opened)));
	assert_eq!(info.key_size, KeySize::AES128);
	assert_eq!(info.ext_km, Some(SrtControlPacket::KeyRefreshResponse(Box::new(km))));
}

#[test]
fn refuses_a_tiny_packet_size() {
	let shake = HandshakeControlInfo {
		max_segment_size: PacketSize(0),
		..test_conclusion()
	};

	assert_eq!(conclude(shake, None), Err(CoreRejectReason::Rogue.into()));
}
