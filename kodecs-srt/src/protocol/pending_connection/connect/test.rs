use std::time::Duration;

use crate::rng::test_rng;
use assert_matches::assert_matches;
use rand::SeedableRng;

use crate::{
	options::{self, PacketCount, PacketSize},
	protocol::pending_connection::ConnectionReject,
};

use super::*;

const TEST_SOCKID: SocketId = SocketId(7655);

fn random<T>() -> T
where
	rand::distr::StandardUniform: rand::distr::Distribution<T>,
{
	test_rng().random()
}

#[test]
fn reject() {
	let (c, _) = test_connect(Some("#!::u=test".parse().unwrap())).start();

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

	let InductionStep::Concluding(c, (packet, _)) = c.handle_packet(Ok((first, test_remote())), Instant::ZERO) else {
		panic!("expected conclusion transition");
	};
	assert_matches!(
		packet,
		Packet::Control(ControlPacket {
			control_type: ControlTypes::Handshake(HandshakeControlInfo {
				shake_type: ShakeType::Conclusion,
				socket_id,
				syn_cookie: 5554,
				..
			}), ..
		}) if socket_id == TEST_SOCKID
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
		ConclusionStep::Rejected(ConnectionReject::Rejected(RejectReason::Server(
			ServerRejectReason::BadMode
		)))
	);
}

/// The conclusion carries the caller's own clock rather than echoing the listener's: libsrt
/// anchors the caller's timestamps at the conclusion's arrival minus its timestamp, so a
/// packet sent a second after the conclusion is stamped a second after it.
#[test]
fn conclusion_carries_the_callers_clock() {
	assert_listener_anchors_the_callers_clock(None);
}

/// A listener that only receives a retransmitted conclusion anchors the caller's clock at the
/// connection's start, not the retransmission's, so the lost first conclusion delays nothing.
#[test]
fn retransmitted_conclusion_carries_the_callers_clock() {
	assert_listener_anchors_the_callers_clock(Some(Duration::from_millis(300)));
}

/// Connects with the first conclusion, or with one retransmitted `lost` later, and asserts the
/// listener's anchor puts a packet sent a second after that conclusion arrives a second after it.
fn assert_listener_anchors_the_callers_clock(lost: Option<Duration>) {
	use crate::protocol::pending_connection::{
		AccessControlResponse,
		listen::{AccessControlOutcome, Listen, ListenPacketOutcome, test::first_data_timestamp},
	};

	let caller: SocketAddr = ([127, 0, 0, 1], 7777).into();
	let (c, _) = test_connect(None).start();
	// The listener's clock is far from the caller's.
	let induction = Packet::Control(ControlPacket {
		timestamp: TimeStamp::from_micros(5_000_000),
		dest_sockid: TEST_SOCKID,
		control_type: ControlTypes::Handshake(HandshakeControlInfo {
			syn_cookie: 5554,
			socket_id: SocketId(5678),
			info: HandshakeVsInfo::V5(HsV5Info::default()),
			init_seq_num: random(),
			max_segment_size: PacketSize(1500),
			max_flow_size: PacketCount(8192),
			shake_type: ShakeType::Induction,
			peer_addr: [127, 0, 0, 1].into(),
		}),
	});
	let sent = Instant::from_elapsed(Duration::from_secs(2));
	let InductionStep::Concluding(c, (conclusion, _)) = c.handle_packet(Ok((induction.clone(), test_remote())), sent)
	else {
		panic!("expected conclusion transition");
	};
	let (arrived, conclusion) = match lost {
		None => (sent, conclusion),
		Some(lost) => {
			let resent = sent.saturating_add(lost);
			(resent, c.retransmit(resent).0)
		}
	};

	let listener = Listen::concluding(
		ConnInitSettings::default(),
		SocketId(5678),
		test_rng(),
		caller,
		5554,
		induction,
	);
	let ListenPacketOutcome::RequestAccess(listener, _) = listener.handle_packet(arrived, (conclusion.clone(), caller))
	else {
		panic!("expected RequestAccess");
	};
	let AccessControlOutcome::Connected((response, _), _) =
		listener.handle_access_control_response(arrived, AccessControlResponse::Accepted(None))
	else {
		panic!("expected the listener to accept");
	};
	let rtt = Duration::from_millis(20);
	let reply = arrived.saturating_add(rtt);
	let ConclusionStep::Connected(connection) = c.handle_packet(Ok((response, test_remote())), reply) else {
		panic!("expected a connection");
	};

	assert_eq!(connection.settings.rtt, rtt);

	let Packet::Control(conclusion) = conclusion else {
		panic!("a conclusion is a control packet");
	};
	let later = arrived.saturating_add(Duration::from_secs(1));
	assert_eq!(
		first_data_timestamp(connection, later),
		conclusion.timestamp + Duration::from_secs(1)
	);
}

fn test_remote() -> SocketAddr {
	([127, 0, 0, 1], 6666).into()
}

fn test_connect(sid: Option<StreamId>) -> Connect<Configured> {
	let mut connect = Connect::new(
		test_remote(),
		[127, 0, 0, 1].into(),
		ConnInitSettings {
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
		&mut rand::rngs::StdRng::seed_from_u64(1),
	);
	connect.local_sockid = TEST_SOCKID;
	connect
}
