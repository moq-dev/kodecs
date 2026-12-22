use assert_matches::assert_matches;

use Action::{ReleaseData, SendPacket, WaitForData};
use ControlTypes::*;
use Packet::*;

use crate::protocol::time::Rtt;

use super::*;

const MILLIS: Duration = Duration::from_millis(1);
const SND: Duration = MILLIS;
const TSBPD: Duration = Duration::from_secs(1);

fn remote_addr() -> SocketAddr {
	([127, 0, 0, 1], 2223).into()
}

fn remote_sockid() -> SocketId {
	SocketId(2)
}

fn local_sockid() -> SocketId {
	SocketId(2)
}

fn new_connection(now: Instant) -> Connection {
	Connection {
		settings: ConnectionSettings {
			remote: remote_addr(),
			remote_sockid: remote_sockid(),
			local_sockid: local_sockid(),
			peer_last_seen: now,
			peer_too_late_packet_drop: true,
			socket_start_time: now,
			rtt: Duration::default(),
			init_seq_num: SeqNumber::new_truncate(0),
			max_payload_size: PacketSize(1316),
			max_recv_payload_size: PacketSize(1456),
			max_flow_size: PacketCount(8192),
			send_tsbpd_latency: TSBPD,
			recv_tsbpd_latency: TSBPD,
			recv_buffer_size: PacketCount(1024),
			send_buffer_size: PacketCount(1024),
			stream_id: None,
			bandwidth: LiveBandwidthMode::Unlimited,
			statistics_interval: Duration::from_secs(10),
			peer_idle_timeout: Duration::from_secs(5),
			too_late_packet_drop: true,
		},
		cipher: None,
		handshake: crate::protocol::handshake::Handshake::Connector,
	}
}

fn media(seq: SeqNumber, payload: &'static [u8]) -> (Packet, SocketAddr) {
	(
		Data(DataPacket {
			dest_sockid: local_sockid(),
			seq_number: seq,
			message_number: MsgNumber::new_truncate(seq.0),
			message_loc: PacketLocation::ONLY,
			in_order_delivery: false,
			retransmitted: false,
			encryption: DataEncryption::None,
			timestamp: TimeStamp::MIN,
			payload: Bytes::from_static(payload),
		}),
		remote_addr(),
	)
}

// libsrt v1.5.6, CUDT::handleSocketPacketReception: bufidx >= capacity
// rejects an arrival and breaks an empty TSBPD/TLPKTDROP connection. That receiver resumes at the
// arrival instead, counting the gap as dropped, since a sender drops too-late packets unannounced.
#[test]
fn receive_window_edges() {
	let now = Instant::ZERO;
	let base = SeqNumber(SeqNumber::MAX - 2);
	for occupied in [false, true] {
		for late_drop in [false, true] {
			for offset in [3, 4, 5] {
				let mut config = new_connection(now);
				config.settings.init_seq_num = base;
				config.settings.recv_buffer_size = PacketCount(4);
				config.settings.too_late_packet_drop = late_drop;
				let mut c = DuplexConnection::new(config);
				if occupied {
					c.handle_packet_input(now, Ok(media(base, b"first")));
				}
				let action = c.handle_input(now, Input::Packet(Ok(media(base + offset, b"last"))));
				if offset == 3 {
					assert_matches!(
						action,
						SendPacket((
							Control(ControlPacket {
								control_type: Nak(_),
								..
							}),
							_
						))
					);
					assert_eq!(c.statistics().rx_unique_data, 1 + u64::from(occupied));
				} else if !occupied && late_drop {
					assert_matches!(action, WaitForData(_));
					assert_eq!(
						c.next_data(now.saturating_add(TSBPD)).map(|m| m.1),
						Some(Bytes::from_static(b"last"))
					);
					assert_eq!(c.statistics().rx_rejected_data, 0);
					assert_eq!(c.statistics().rx_dropped_data, u64::from(offset));
					continue;
				} else {
					assert_matches!(action, WaitForData(_));
					assert_eq!(
						c.next_data(now.saturating_add(TSBPD)).map(|m| m.1),
						occupied.then(|| Bytes::from_static(b"first"))
					);
				}
				assert_eq!(c.statistics().rx_rejected_data, u64::from(offset >= 4));
				assert_eq!(c.statistics().rx_dropped_data, 0);
			}
		}
	}
}

#[test]
fn gap_feedback_repair_and_timer_only_playout() {
	let start = Instant::ZERO;
	let base = SeqNumber(SeqNumber::MAX - 1);
	for repair in [false, true] {
		let mut config = new_connection(start);
		config.settings.init_seq_num = base;
		config.settings.recv_buffer_size = PacketCount(4);
		let mut c = DuplexConnection::new(config);
		c.handle_packet_input(start, Ok(media(base + 2, b"third")));
		for now in [start, start.saturating_add(TSBPD / 2)] {
			c.check_timers(now);
			let Some((
				Control(ControlPacket {
					control_type: Nak(holes),
					..
				}),
				_,
			)) = c.next_packet(now)
			else {
				panic!("expected in-window loss feedback");
			};
			assert_eq!(holes.iter_ranges().collect::<Vec<_>>(), [(base, base + 1)]);
		}
		let now = start.saturating_add(TSBPD / 2);
		if repair {
			c.handle_packet_input(now, Ok(media(base + 1, b"second")));
			c.handle_packet_input(now, Ok(media(base, b"first")));
		} else {
			// The same loss is explicitly abandoned twice, then crossed by playout.
			let request = Control(ControlPacket {
				dest_sockid: local_sockid(),
				timestamp: TimeStamp::MIN + TSBPD / 2,
				control_type: ControlTypes::new_drop_request(MsgNumber(0), base + 1..base + 2),
			});
			for _ in 0..2 {
				c.handle_packet_input(now, Ok((request.clone(), remote_addr())));
			}
			assert_eq!(c.statistics().rx_dropped_data, 1);
		}
		let release = start.saturating_add(TSBPD + Duration::from_millis(5));
		c.check_timers(release);
		if repair {
			assert_eq!(c.next_data(release).unwrap().1, &b"first"[..]);
			assert_eq!(c.next_data(release).unwrap().1, &b"second"[..]);
		}
		assert_eq!(c.next_data(release).unwrap().1, &b"third"[..]);
		c.handle_packet_input(release, Ok(media(base, b"late copy")));
		assert_eq!(c.statistics().rx_belated_data, 1);
		assert_eq!(c.statistics().rx_dropped_data, if repair { 0 } else { 2 });
	}
}

/// A peer's junk is counted and ignored rather than logged above debug.
#[test]
fn junk_is_counted() {
	let now = Instant::ZERO;
	let mut c = DuplexConnection::new(new_connection(now));
	let (packet, _) = media(SeqNumber::new_truncate(0), b"elsewhere");
	c.handle_packet_input(now, Ok((packet, ([127, 0, 0, 1], 9999).into())));
	let (mut packet, from) = media(SeqNumber::new_truncate(0), b"another socket");
	if let Data(data) = &mut packet {
		data.dest_sockid = SocketId(7);
	}
	c.handle_packet_input(now, Ok((packet, from)));
	c.handle_packet_input(now, Err(PacketParseError::NotEnoughData.into()));

	assert_eq!(c.statistics().rx_unsolicited, 2);
	assert_eq!(c.statistics().rx_parse_errors, 1);
	assert_eq!(c.statistics().rx_all_packets, 0);
	assert!(c.is_open());
}

/// A data packet larger than the negotiated MSS allows is refused before it takes a slot.
#[test]
fn an_oversized_payload_is_refused() {
	let now = Instant::ZERO;
	let mut c = DuplexConnection::new(new_connection(now));
	static OVERSIZED: [u8; 1457] = [0; 1457];
	c.handle_packet_input(now, Ok(media(SeqNumber(0), &OVERSIZED)));
	assert_eq!(c.statistics().rx_rejected_data, 1);
	assert_eq!(c.statistics().rx_unique_data, 0);
	c.handle_packet_input(now, Ok(media(SeqNumber(0), &OVERSIZED[..1456])));
	assert_eq!(c.statistics().rx_unique_data, 1);
}

#[test]
fn idle_ends_network_input_while_local_playout_drains() {
	let now = Instant::ZERO;
	for shutdown in [false, true] {
		let mut config = new_connection(now);
		let latency = Duration::from_secs(8);
		config.settings.recv_tsbpd_latency = latency;
		let idle = now.saturating_add(config.settings.peer_idle_timeout);
		let mut c = DuplexConnection::new(config);
		c.handle_packet_input(now, Ok(media(SeqNumber(0), b"final")));
		assert_eq!(c.close_cause(), None);
		if shutdown {
			c.handle_packet_input(
				now,
				Ok((
					Control(ControlPacket {
						timestamp: TimeStamp::MIN,
						dest_sockid: local_sockid(),
						control_type: Shutdown,
					}),
					remote_addr(),
				)),
			);
		}
		assert_eq!(c.close_cause(), shutdown.then_some(Close::Shutdown));
		c.check_timers(idle);
		let cause = if shutdown { Close::Shutdown } else { Close::PeerIdle };
		assert_eq!(c.close_cause(), Some(cause));
		c.handle_packet_input(idle, Ok(media(SeqNumber(1), b"expired")));
		assert_eq!(c.statistics().rx_unique_data, 1);
		let release = now.saturating_add(latency);
		assert_eq!(c.next_timer(idle, true), release);
		assert!(c.next_data(idle).is_none());
		assert_eq!(c.next_data(release).unwrap().1, &b"final"[..]);
		assert!(c.should_close(release));
		assert_eq!(c.close_cause(), Some(cause));
	}
}

/// A peer that went silent can't fill its losses, so they don't hold the drain open.
#[test]
fn a_silent_peer_leaves_only_deliverable_media_to_drain() {
	let now = Instant::ZERO;
	let latency = Duration::from_secs(8);
	for late_drop in [false, true] {
		let mut config = new_connection(now);
		config.settings.recv_tsbpd_latency = latency;
		config.settings.too_late_packet_drop = late_drop;
		let idle = now.saturating_add(config.settings.peer_idle_timeout);
		let mut c = DuplexConnection::new(config);
		c.handle_packet_input(now, Ok(media(SeqNumber(0), b"whole")));
		// Packet 1 is lost, and packet 2 starts a message that never ends.
		let (Data(mut unfinished), from) = media(SeqNumber(2), b"unfinished") else {
			unreachable!()
		};
		unfinished.message_loc = PacketLocation::FIRST;
		unfinished.timestamp = TimeStamp::MIN + latency * 100;
		c.handle_packet_input(now, Ok((Data(unfinished), from)));

		c.check_timers(idle);
		assert_eq!(c.close_cause(), Some(Close::PeerIdle));
		assert_eq!(c.statistics().rx_dropped_data, 2);
		let release = now.saturating_add(latency);
		assert_eq!(c.next_timer(idle, true), release);
		assert_eq!(c.next_data(release).unwrap().1, &b"whole"[..]);
		assert!(c.next_data(release).is_none());
		assert!(c.should_close(release));
	}
}

#[test]
fn local_close_survives_peer_idle_during_flush() {
	let now = Instant::ZERO;
	let mut c = DuplexConnection::new(new_connection(now));
	c.handle_data_input(now, Some((now, Bytes::from_static(b"pending"))));
	c.handle_input(now, Input::Data(None));
	assert!(c.is_open());
	assert_eq!(c.close_cause(), Some(Close::Local));
	let idle = now.saturating_add(c.settings().peer_idle_timeout);
	c.check_timers(idle);
	assert!(c.should_close(idle));
	assert_eq!(c.close_cause(), Some(Close::Local));
}

#[test]
fn socket_error_and_abort_have_distinct_causes() {
	let now = Instant::ZERO;
	let mut c = DuplexConnection::new(new_connection(now));
	let error = ReceivePacketError::Io(io::ErrorKind::ConnectionReset.into());
	assert_eq!(c.handle_input(now, Input::Packet(Err(error))), Action::Close);
	assert_eq!(c.close_cause(), Some(Close::Socket));

	let mut c = DuplexConnection::new(new_connection(now));
	c.abort(now);
	assert!(!c.is_open());
	assert_eq!(c.close_cause(), Some(Close::Aborted));
}

#[test]
fn input_data_close() {
	let start = Instant::ZERO;
	let mut config = new_connection(start);
	config.settings.init_seq_num = SeqNumber(2);
	let mut connection = DuplexConnection::new(config);

	let mut now = start;
	assert_matches!(connection.handle_input(now, Input::Timer), WaitForData(_));
	assert_eq!(
		connection.handle_input(now, Input::Data(Some((start, Bytes::new())))),
		WaitForData(SND)
	);
	assert_eq!(
		connection.handle_input(now, Input::Data(Some((start, Bytes::new())))),
		WaitForData(SND)
	);

	assert_eq!(
		connection.handle_input(now, Input::Data(None)),
		WaitForData(SND),
		"input data 'close' should drain the send buffers"
	);

	now = now.saturating_add(SND);
	assert_matches!(connection.handle_input(now, Input::Timer), SendPacket((Data(_), _)));
	assert_matches!(connection.handle_input(now, Input::Timer), WaitForData(_));
	now = now.saturating_add(SND);
	assert_matches!(connection.handle_input(now, Input::Timer), SendPacket((Data(_), _)));

	// acknowledge first packet
	let packet = Control(ControlPacket {
		timestamp: TimeStamp::MIN,
		dest_sockid: SocketId(2),
		control_type: Ack(Acknowledgement::Full(
			SeqNumber(3),
			AckStatistics {
				rtt: Rtt::new(TimeSpan::ZERO, TimeSpan::ZERO).unwrap(),
				buffer_available: 10000,
				packet_receive_rate: None,
				estimated_link_capacity: None,
				data_receive_rate: None,
			},
			FullAckSeqNumber::INITIAL,
		)),
	});
	assert_eq!(
		connection.handle_input(now, Input::Packet(Ok((packet, remote_addr())))),
		SendPacket((
			Control(ControlPacket {
				timestamp: TimeStamp::from_micros(2_000),
				dest_sockid: SocketId(2),
				control_type: Ack2(FullAckSeqNumber::INITIAL),
			}),
			remote_addr()
		))
	);

	// if the last packet was not acknowledged wait for drain timeout to actually close
	//  which can include sending keep alive messages too
	now = now.saturating_add(Duration::from_secs(4));
	assert_matches!(
		connection.handle_input(now, Input::Timer),
		SendPacket((
			Control(ControlPacket {
				control_type: Shutdown,
				..
			}),
			_
		))
	);
	assert_eq!(connection.handle_input(now, Input::Timer), Action::Close);
}

/// Opens a sender and sends `count` empty payloads, numbered from 2.
fn send_payloads(count: u32) -> (DuplexConnection, Instant) {
	let start = Instant::ZERO;
	let mut config = new_connection(start);
	config.settings.init_seq_num = SeqNumber(2);
	let mut connection = DuplexConnection::new(config);
	let mut now = start;
	for _ in 0..count {
		connection.handle_input(now, Input::Data(Some((start, Bytes::new()))));
	}
	for _ in 0..count {
		now = now.saturating_add(SND);
		assert_matches!(connection.handle_input(now, Input::Timer), SendPacket((Data(_), _)));
	}
	(connection, now)
}

fn full_ack(acked: u32, rtt: Duration, full_ack: FullAckSeqNumber) -> Packet {
	Control(ControlPacket {
		timestamp: TimeStamp::MIN,
		dest_sockid: SocketId(2),
		control_type: Ack(Acknowledgement::Full(
			SeqNumber(acked),
			AckStatistics {
				rtt: Rtt::new(TimeSpan::saturating_from(rtt), TimeSpan::ZERO).unwrap(),
				buffer_available: 10000,
				packet_receive_rate: None,
				estimated_link_capacity: None,
				data_receive_rate: None,
			},
			full_ack,
		)),
	})
}

/// A sender reports the round trip its peer's latest accepted ACK carries, and a duplicate of
/// the last full ACK, accepted without being applied, leaves it.
#[test]
fn the_sender_reports_the_peer_round_trip() {
	let (mut connection, now) = send_payloads(2);
	assert_eq!(connection.statistics().tx_average_rtt, None);

	for (acked, rtt, full, reported) in [
		(3, 40, FullAckSeqNumber::INITIAL, 40),
		(4, 50, FullAckSeqNumber::INITIAL + 1, 50),
		(4, 70, FullAckSeqNumber::INITIAL + 1, 50),
	] {
		let packet = full_ack(acked, rtt * MILLIS, full);
		assert_matches!(
			connection.handle_input(now, Input::Packet(Ok((packet, remote_addr())))),
			SendPacket((
				Control(ControlPacket {
					control_type: Ack2(_),
					..
				}),
				_
			))
		);
		assert_eq!(connection.statistics().tx_average_rtt, Some(reported * MILLIS));
	}
}

/// Retransmissions count when they leave the output queue, as `tx_data` does, so a snapshot
/// taken while some wait in it still splits `tx_data` into new and retransmitted packets.
#[test]
fn queued_retransmissions_are_not_counted_yet() {
	let (mut connection, now) = send_payloads(3);
	let nak = Control(ControlPacket {
		timestamp: TimeStamp::MIN,
		dest_sockid: SocketId(2),
		control_type: Nak((SeqNumber(2)..SeqNumber(5)).into()),
	});
	connection.handle_input(now, Input::Packet(Ok((nak, remote_addr()))));
	assert_matches!(
		connection.handle_input(now.saturating_add(3 * SND), Input::Timer),
		SendPacket((
			Data(DataPacket {
				retransmitted: true,
				..
			}),
			_
		))
	);
	let stats = connection.statistics();
	assert_eq!(stats.tx_data, 4);
	assert_eq!(stats.tx_unique_data, 3);
	assert_eq!(stats.tx_retransmit_data, 1);
	assert_eq!(stats.tx_retransmit_bytes, stats.tx_bytes / 4);
}

/// A retransmission the driver refuses is never sent or counted, and the peer's next NAK
/// offers it again.
#[test]
fn a_refused_retransmission_is_offered_again() {
	let (mut connection, mut now) = send_payloads(3);
	let nak = || {
		Control(ControlPacket {
			timestamp: TimeStamp::MIN,
			dest_sockid: SocketId(2),
			control_type: Nak((SeqNumber(3)..SeqNumber(4)).into()),
		})
	};
	let before = connection.statistics().clone();
	connection.handle_input(now, Input::Packet(Ok((nak(), remote_addr()))));
	now = now.saturating_add(3 * SND);
	connection.check_timers(now);
	let mut offered = Vec::new();
	assert_eq!(
		connection.next_packet_with(now, |d| {
			offered.push(d.seq_number);
			false
		}),
		None
	);
	assert_eq!(offered, [SeqNumber(3)]);
	let stats = connection.statistics();
	assert_eq!(stats.tx_all_packets, before.tx_all_packets);
	assert_eq!(stats.tx_retransmit_data, 0);
	connection.assert_bounded();

	connection.handle_data_input(now, Some((now, Bytes::from_static(b"new payload"))));
	now = now.saturating_add(SND);
	connection.check_timers(now);
	assert_matches!(
		connection.next_packet_with(now, |_| false),
		Some((
			Data(DataPacket {
				retransmitted: false,
				..
			}),
			_
		))
	);

	connection.handle_input(now, Input::Packet(Ok((nak(), remote_addr()))));
	now = now.saturating_add(3 * SND);
	connection.check_timers(now);
	assert_matches!(
		connection.next_packet_with(now, |_| true),
		Some((
			Data(DataPacket {
				seq_number: SeqNumber(3),
				retransmitted: true,
				..
			}),
			_
		))
	);
	assert_eq!(connection.statistics().tx_retransmit_data, 1);
}

#[test]
fn refused_repairs_leave_the_current_slots_for_media() {
	let (mut c, now) = send_payloads(6);
	let nak = Control(ControlPacket {
		timestamp: TimeStamp::MIN,
		dest_sockid: local_sockid(),
		control_type: Nak((SeqNumber(2)..SeqNumber(8)).into()),
	});
	c.handle_input(now, Input::Packet(Ok((nak, remote_addr()))));
	for _ in 0..3 {
		c.handle_data_input(now, Some((now, Bytes::new())));
	}

	let now = now.saturating_add(3 * SND);
	c.check_timers(now);
	let mut refused = 0;
	let sent = std::iter::from_fn(|| {
		c.next_packet_with(now, |_| {
			refused += 1;
			false
		})
	})
	.count();
	assert_eq!(sent, 3, "only the three elapsed slots can send media");
	assert_eq!(refused, 6);
	assert_eq!(c.statistics().tx_unique_data, 9);

	let now = now.saturating_add(5 * SND);
	for _ in 0..3 {
		c.handle_data_input(now, Some((now, Bytes::new())));
	}
	c.check_timers(now);
	assert_eq!(
		std::iter::from_fn(|| c.next_packet(now)).count(),
		1,
		"idle earns no credit"
	);
}

/// Refusing a retransmission leaves the keepalive deadline unchanged.
#[test]
fn a_refused_retransmission_does_not_delay_keepalive() {
	let (mut connection, mut now) = send_payloads(1);
	connection.handle_input(
		now,
		Input::Packet(Ok((
			Control(ControlPacket {
				timestamp: TimeStamp::MIN,
				dest_sockid: SocketId(2),
				control_type: Nak((SeqNumber(2)..SeqNumber(3)).into()),
			}),
			remote_addr(),
		))),
	);
	now = now.saturating_add(3 * SND);
	connection.check_timers(now);
	assert_eq!(connection.next_packet_with(now, |_| false), None);

	let keepalive_deadline = now.saturating_add(Duration::from_secs(1));
	assert!(connection.check_timers(keepalive_deadline) > keepalive_deadline);
	assert_matches!(
		connection.next_packet_with(keepalive_deadline, |_| false),
		Some((
			Control(ControlPacket {
				control_type: KeepAlive,
				..
			}),
			_
		))
	);
	assert_eq!(connection.next_packet_with(keepalive_deadline, |_| false), None);
}

/// A driver with no room for released data isn't woken by a message waiting for that room.
#[test]
fn a_full_driver_sleeps_through_a_waiting_message() {
	let start = Instant::ZERO;
	let mut sender = DuplexConnection::new(new_connection(start));
	let mut receiver = DuplexConnection::new(new_connection(start));

	sender.handle_input(start, Input::Data(Some((start, Bytes::from_static(b"payload")))));
	let now = start.saturating_add(SND);
	let SendPacket(packet) = sender.handle_input(now, Input::Timer) else {
		panic!("the payload goes out once the send period passes");
	};
	receiver.handle_packet_input(now, Ok(packet));

	let now = now.saturating_add(TSBPD * 2);
	receiver.check_timers(now);
	assert_eq!(receiver.next_timer(now, true), now, "the message is due");
	assert!(receiver.next_timer(now, false) > now);
	assert!(receiver.next_data(now).is_some());
}

#[test]
fn too_late_packet_drop() {
	let start = Instant::ZERO;
	let mut connection = DuplexConnection::new(new_connection(start));

	let mut now = start;
	assert_matches!(connection.handle_input(now, Input::Timer), WaitForData(_));
	assert_eq!(
		connection.handle_input(now, Input::Data(Some((start, Bytes::new())))),
		WaitForData(SND)
	);
	// the last packet sent is kept around for retransmit on flush
	// keeping this original behavior intact otherwise integration tests fail
	assert_eq!(
		connection.handle_input(now, Input::Data(Some((start, Bytes::new())))),
		WaitForData(SND)
	);

	now = now.saturating_add(SND);
	assert_matches!(
		connection.handle_input(now, Input::Timer),
		SendPacket((Data(DataPacket { seq_number, retransmitted: false, .. }), _)) if seq_number.0 == 0
	);
	assert_matches!(
		connection.handle_input(now, Input::Timer),
		SendPacket((Data(DataPacket {seq_number, retransmitted: false, ..}), _)) if seq_number.0 == 1
	);

	// Both unacknowledged probe packets are retransmitted, paced a period apart: an idle
	// sender banks no burst.
	now = now.saturating_add(TSBPD);

	assert_matches!(
		connection.handle_input(now, Input::Timer),
		SendPacket((Data(DataPacket {seq_number, retransmitted: true, ..}), _)) if seq_number.0 == 0
	);
	assert_eq!(connection.handle_input(now, Input::Timer), WaitForData(SND));
	now = now.saturating_add(SND);
	assert_matches!(
		connection.handle_input(now, Input::Timer),
		SendPacket((Data(DataPacket {seq_number, retransmitted: true, ..}), _)) if seq_number.0 == 1
	);

	assert_matches!(connection.handle_input(now, Input::Timer), WaitForData(_));

	now = now.saturating_add(TSBPD / 4); // TSBPD * 1.25
	assert_matches!(connection.handle_input(now, Input::Timer), WaitForData(_));

	// https://datatracker.ietf.org/doc/html/draft-sharabayko-srt-00#section-3.2.9
	//
	// 3.2.9.  Message Drop Request
	//
	//    A Message Drop Request control packet is sent by the sender to the
	//    receiver when it requests the retransmission of an unacknowledged
	//    packet (all or part of a message) which is not present in the
	//    sender's buffer.  This may happen, for example, when a TTL parameter
	//    (passed in the sending function) triggers a timeout for
	//    retransmitting lost packets which constitute parts of a message,
	//    causing these packets to be removed from the sender's buffer.
	//
	//    The sender notifies the receiver that it must not wait for
	//    retransmission of this message.  Note that a Message Drop Request
	//    control packet is not sent if the Too Late Packet Drop mechanism
	//    (Section 4.6) causes the sender to drop a message, as in this case
	//    the receiver is expected to drop it anyway.
	assert_eq!(
		connection.handle_input(
			now,
			Input::Packet(Ok((
				Control(ControlPacket {
					timestamp: TimeStamp::MIN + 2 * SND + TSBPD + TSBPD / 4,
					dest_sockid: remote_sockid(),
					control_type: Nak((SeqNumber(0)..SeqNumber(2)).into()),
				}),
				remote_addr()
			)))
		),
		SendPacket((
			Control(ControlPacket {
				timestamp: TimeStamp::MIN + 2 * SND + TSBPD + TSBPD / 4,
				dest_sockid: remote_sockid(),
				control_type: DropRequest {
					msg_to_drop: MsgNumber(0),
					range: SeqNumber(0)..=SeqNumber(1)
				}
			}),
			remote_addr()
		))
	);
}

/// Send one payload at the first send period and return when it went out.
fn send_one(c: &mut DuplexConnection, start: Instant) -> Instant {
	c.handle_input(start, Input::Data(Some((start, Bytes::from_static(b"payload")))));
	let now = start.saturating_add(SND);
	assert_matches!(
		c.handle_input(now, Input::Timer),
		SendPacket((
			Data(DataPacket {
				retransmitted: false,
				..
			}),
			_
		))
	);
	now
}

/// With no loss to report, nothing but the retransmission timeout wakes a sender holding an
/// unacknowledged packet, and polling at that exact instant resends it.
#[test]
fn a_retransmission_timeout_wakes_the_driver() {
	let start = Instant::ZERO;
	let mut c = DuplexConnection::new(new_connection(start));
	let sent = send_one(&mut c, start);
	// With no RTT measured, the timeout is mean + 4 * variance + 2 * SYN.
	assert_eq!(c.handle_input(sent, Input::Timer), WaitForData(2 * Timers::SYN));
	let rto = sent.saturating_add(2 * Timers::SYN);
	assert_matches!(
		c.handle_input(rto, Input::Timer),
		SendPacket((
			Data(DataPacket {
				retransmitted: true,
				..
			}),
			_
		))
	);
}

/// Flush all packets with a full ACK that updates the RTT while closing.
fn acknowledged_tail(mut config: Connection, start: Instant, origins: &[Instant]) -> (DuplexConnection, Instant) {
	config.settings.peer_too_late_packet_drop = false;
	let mut c = DuplexConnection::new(config);
	for &origin in origins {
		c.handle_data_input(start, Some((origin, Bytes::from_static(b"tail"))));
	}
	c.handle_data_input(start, None);
	let mut sent = start;
	for _ in origins {
		sent = sent.saturating_add(SND);
		assert_matches!(c.handle_input(sent, Input::Timer), SendPacket((Data(_), _)));
	}
	let ack = full_ack(origins.len() as u32, 40 * MILLIS, FullAckSeqNumber::INITIAL);
	assert_matches!(
		c.handle_input(sent, Input::Packet(Ok((ack, remote_addr())))),
		SendPacket((
			Control(ControlPacket {
				control_type: Ack2(_),
				..
			}),
			_
		))
	);
	(c, sent)
}

#[test]
fn encrypted_listener_allows_for_response_preparation() {
	let verdict = Instant::from_elapsed(3 * TSBPD);
	let mut config = new_connection(verdict);
	config.cipher = crate::fuzz::open_connection(Some(MediaDirection::Send), config.settings.init_seq_num).cipher;
	config.handshake = super::Handshake::Listener(
		Box::new(KeepAlive),
		crate::protocol::handshake::ResponseDelay::Preparing(verdict),
	);
	let sent = verdict.saturating_add(30 * MILLIS);
	// The peer anchors our verdict timestamp at receipt, before adding the normal margin.
	assert_shutdown_at(
		config,
		sent,
		&[sent],
		sent.saturating_add(TSBPD + 30 * MILLIS + 25 * MILLIS),
	);
}

fn assert_shutdown_at(config: Connection, start: Instant, origins: &[Instant], expected: Instant) {
	let (mut c, mut now) = acknowledged_tail(config, start, origins);
	loop {
		match c.handle_input(now, Input::Timer) {
			WaitForData(wait) => {
				assert!(!wait.is_zero(), "spun at {now:?}");
				now = now.saturating_add(wait);
				assert!(now <= expected);
			}
			SendPacket((
				Control(ControlPacket {
					control_type: KeepAlive,
					..
				}),
				_,
			)) => {}
			SendPacket((
				Control(ControlPacket {
					control_type: Shutdown, ..
				}),
				_,
			)) => break,
			action => panic!("{action:?} before shutdown"),
		}
	}
	assert_eq!(now, expected, "origins {origins:?}");
}

#[test]
fn shutdown_waits_for_playout_but_never_past_drain() {
	let start = Instant::from_elapsed(3 * TSBPD);
	// A fresh packet needs the negotiated latency, half the updated RTT and 5 ms of clock drift.
	let playout = start.saturating_add(TSBPD + 25 * MILLIS);
	let future = start.saturating_add(10 * TSBPD);
	for (origins, expected) in [
		(&[start][..], playout),
		// An older final message must not cut short the preceding packet's playout.
		(&[start, Instant::ZERO], playout),
		(&[Instant::ZERO, start], playout),
		(&[future], start.saturating_add(2 * TSBPD)),
		(&[future, start], start.saturating_add(2 * TSBPD)),
		(&[Instant::ZERO], start.saturating_add(SND)),
	] {
		assert_shutdown_at(new_connection(start), start, origins, expected);
	}
}

#[test]
fn shutdown_without_media_is_immediate() {
	let now = Instant::ZERO;
	let mut c = DuplexConnection::new(new_connection(now));
	assert_matches!(
		c.handle_input(now, Input::Data(None)),
		SendPacket((
			Control(ControlPacket {
				control_type: Shutdown,
				..
			}),
			_
		))
	);
}

#[test]
fn peer_close_preempts_the_playout_hold() {
	let start = Instant::ZERO;
	for idle in [false, true] {
		let (mut c, now) = acknowledged_tail(new_connection(start), start, &[start]);
		assert_matches!(c.handle_input(now, Input::Timer), WaitForData(_));
		if idle {
			c.on_peer_idle_timeout(now);
		} else {
			let shutdown = Control(ControlPacket {
				timestamp: TimeStamp::MIN,
				dest_sockid: local_sockid(),
				control_type: Shutdown,
			});
			c.handle_packet_input(now, Ok((shutdown, remote_addr())));
		}
		assert!(c.should_close(now));
	}
}

/// A closing sender whose last packet is never acknowledged shuts down at its drain deadline,
/// and polling at that exact instant does it, waking for nothing in between but its own timers.
#[test]
fn shutdown_fires_at_its_deadline() {
	let start = Instant::ZERO;
	let mut config = new_connection(start);
	// Otherwise the late packet is dropped, which flushes the sender early.
	config.settings.peer_too_late_packet_drop = false;
	let mut c = DuplexConnection::new(config);
	let mut now = send_one(&mut c, start);
	assert_matches!(c.handle_input(now, Input::Data(None)), WaitForData(_));
	let deadline = now.saturating_add(2 * TSBPD);

	let mut wakes = 0;
	loop {
		match c.handle_input(now, Input::Timer) {
			WaitForData(wait) => {
				assert!(!wait.is_zero(), "spun at {now:?}");
				now = now.saturating_add(wait);
				wakes += 1;
			}
			SendPacket((
				Control(ControlPacket {
					control_type: Shutdown, ..
				}),
				_,
			)) => break,
			SendPacket(_) => {}
			action => panic!("{action:?} before shutdown"),
		}
	}
	assert_eq!(now, deadline);
	// Retransmission timeouts back off and a keepalive goes out each second.
	assert!(wakes < 20, "woke {wakes} times");
	assert_eq!(c.handle_input(now, Input::Timer), Action::Close);
}

/// A driver that only calls `check_timers` sleeps between deadlines on a quiet link, and
/// still finds the statistics report the timer found due when it asks.
#[test]
fn a_timer_only_driver_neither_spins_nor_loses_statistics() {
	let start = Instant::ZERO;
	let mut config = new_connection(start);
	config.settings.peer_idle_timeout = Duration::from_secs(60);
	config.settings.statistics_interval = Duration::from_secs(1);
	let mut c = DuplexConnection::new(config);

	let mut now = start;
	let mut wakes = 0;
	while now < start.saturating_add(Duration::from_secs(30)) {
		let next = c.check_timers(now);
		while c.next_packet(now).is_some() {}
		assert!(next > now, "spun at {now:?}");
		now = next;
		wakes += 1;
	}
	// A keepalive and a statistics report each second, at the same instants.
	assert!(wakes <= 31, "woke {wakes} times");
	assert!(c.should_update_statistics(now));
	assert!(!c.should_update_statistics(now), "one report per interval");
}

/// A NAK reports no more losses than fit a segment's payload, so a burst of scattered losses
/// takes several NAKs rather than one the network can't carry.
#[test]
fn a_nak_fits_the_negotiated_segment() {
	let start = Instant::ZERO;
	let mut c = DuplexConnection::new(new_connection(start));
	// Every other packet lost: one loss list entry each.
	for n in 0..1000 {
		c.handle_packet_input(start, Ok(media(SeqNumber(2 * n), b"")));
	}
	while c.next_packet(start).is_some() {}

	let largest = media(SeqNumber(0), &[0; 1456]).0.wire_size();
	let now = start.saturating_add(Duration::from_millis(100));
	let mut reported = 0;
	loop {
		c.check_timers(now);
		let Some((packet, _)) = c.next_packet(now) else {
			break;
		};
		if let Control(ControlPacket {
			control_type: Nak(ref losses),
			..
		}) = packet
		{
			assert!(packet.wire_size() <= largest, "{} bytes", packet.wire_size());
			reported += losses.iter_compressed().count();
		}
	}
	assert_eq!(reported, 1456 / 4, "one full NAK this period");
}

/// Every packet a NAK names that the sender dropped is answered at once, so a receiver that waits
/// for its losses releases what is behind them. Once it acknowledges them, or where nothing was
/// ever sent, the same NAK gets no answer: a peer can't draw drop requests for packets it can't
/// miss.
#[test]
fn drop_requests_answer_only_packets_the_peer_can_miss() {
	const LOST: u32 = 1456 / 4;
	let mut now = Instant::ZERO;
	let mut sender = DuplexConnection::new(new_connection(now));
	let mut config = new_connection(now);
	config.settings.too_late_packet_drop = false;
	let mut receiver = DuplexConnection::new(config);

	// Every other packet is lost however often it is sent, and the sender hears nothing back.
	let mut unsent = 2 * LOST;
	while sender.statistics().tx_dropped_data < u64::from(2 * LOST) {
		now = now.saturating_add(Duration::from_millis(1));
		if unsent > 0 {
			sender.handle_data_input(now, Some((now, Bytes::from_static(b"payload"))));
			unsent -= 1;
		}
		sender.check_timers(now);
		while let Some((packet, _)) = sender.next_packet(now) {
			if matches!(&packet, Data(data) if data.seq_number % 2 == 1) {
				receiver.handle_packet_input(now, Ok((packet, remote_addr())));
			}
		}
	}
	while receiver.next_packet(now).is_some() {}
	assert_eq!(receiver.statistics().rx_unique_data, u64::from(LOST));

	let drop_requests = |connection: &mut DuplexConnection, now, nak: &CompressedLossList| {
		let nak = ControlPacket {
			timestamp: TimeStamp::from_micros(0),
			dest_sockid: SocketId(2),
			control_type: Nak(nak.clone()),
		};
		connection.handle_packet_input(now, Ok((nak.into(), remote_addr())));
		std::iter::from_fn(|| connection.next_packet(now))
			.filter(|(packet, _)| {
				packet
					.control()
					.is_some_and(|c| matches!(c.control_type, DropRequest { .. }))
			})
			.map(|(packet, _)| packet)
			.collect::<Vec<_>>()
	};
	let mut naks = Vec::new();
	while receiver.statistics().rx_dropped_data < u64::from(LOST) {
		assert!(naks.len() < 10, "the losses aren't answered");
		now = now.saturating_add(Duration::from_millis(10));
		receiver.check_timers(now);
		while let Some((packet, _)) = receiver.next_packet(now) {
			let Some(Nak(nak)) = packet.control().map(|control| &control.control_type) else {
				sender.handle_packet_input(now, Ok((packet, remote_addr())));
				continue;
			};
			let answers = drop_requests(&mut sender, now, nak);
			assert_eq!(answers.len(), nak.iter_ranges().count(), "one for each loss");
			for answer in answers {
				receiver.handle_packet_input(now, Ok((answer, remote_addr())));
			}
			naks.push(nak.clone());
		}
	}
	let released = std::iter::from_fn(|| receiver.next_data(now)).count();
	assert_eq!(released, LOST as usize, "every packet received is released");

	// The receiver acknowledges past its losses, and the sender drops nothing more.
	for _ in 0..10 {
		now = now.saturating_add(Duration::from_millis(10));
		receiver.check_timers(now);
		while let Some((packet, _)) = receiver.next_packet(now) {
			sender.handle_packet_input(now, Ok((packet, remote_addr())));
		}
	}
	let mut silent = DuplexConnection::new(new_connection(now));
	for nak in &naks {
		assert_eq!(drop_requests(&mut sender, now, nak), [], "acknowledged");
		assert_eq!(drop_requests(&mut silent, now, nak), [], "never sent");
	}
}

/// A connection that received media and then ends its own stream closes once the application
/// takes that media: the peer stops on our SHUTDOWN, so no ACK2 for it ever comes.
#[test]
fn closing_after_receiving_awaits_no_ack2() {
	let start = Instant::ZERO;
	let mut c = DuplexConnection::new(new_connection(start));
	c.handle_packet_input(start, Ok(media(SeqNumber(0), b"last")));

	let mut now = start;
	let mut input = Input::Data(None);
	let mut released = false;
	loop {
		match c.handle_input(now, input) {
			Action::Close => break,
			ReleaseData(_) => {
				released = true;
				input = Input::DataReleased;
			}
			SendPacket(_) => input = Input::PacketSent,
			WaitForData(wait) => {
				now = now.saturating_add(wait);
				input = Input::Timer;
			}
			action => panic!("{action:?}"),
		}
	}
	assert!(released);
	assert_eq!(now, start.saturating_add(TSBPD), "closed as the media is released");
}

/// A driver that drains `next_packet` without reporting `PacketSent` still paces: the pacer
/// idles once it has sent all it had, so a frame queued later doesn't find credit for the idle
/// periods in between.
#[test]
fn a_split_driver_keeps_pacing_after_idling() {
	let start = Instant::ZERO;
	let mut c = DuplexConnection::new(new_connection(start));
	let sent = |c: &mut DuplexConnection, now: Instant| {
		c.check_timers(now);
		std::iter::from_fn(|| c.next_packet(now))
			.filter(|(p, _)| matches!(p, Data(_)))
			.count()
	};
	c.handle_data_input(start, Some((start, Bytes::from_static(b"first"))));
	assert_eq!(sent(&mut c, start.saturating_add(SND)), 1);

	let frame = start.saturating_add(11 * SND);
	for _ in 0..10 {
		c.handle_data_input(frame, Some((frame, Bytes::from_static(b"frame"))));
	}
	assert_eq!(sent(&mut c, frame), 1, "one period's worth");
	assert_eq!(sent(&mut c, frame.saturating_add(SND)), 1);
}
