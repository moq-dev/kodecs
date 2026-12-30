use self::Action::{ReleaseData, SendPacket, WaitForData};
use crate::{
	api::{HandshakeVsInfo, HsV5Info},
	assert_matches,
	support::*,
};
use ControlTypes::*;
use Packet::*;

use super::*;

const MILLIS: Duration = Duration::from_millis(1);
const SND: Duration = MILLIS;
const TSBPD: Duration = Duration::from_secs(1);
/// A drop request on the wire, headers included.
const DROP_REQUEST_SIZE: usize = Packet::HEADER_SIZE as usize + 8;

fn remote_addr() -> SocketAddr {
	([127, 0, 0, 1], 2223).into()
}

fn remote_sockid() -> SocketId {
	SocketId(2)
}

fn local_sockid() -> SocketId {
	SocketId(2)
}

/// The next thing an engine has for its driver.
#[derive(Debug, PartialEq)]
enum Action {
	SendPacket(Packet),
	ReleaseData((Instant, Bytes)),
	/// Nothing, until this long passes.
	WaitForData(Duration),
	Close,
}

impl Action {
	/// What the control packet it sends says.
	fn said(self) -> Option<ControlTypes> {
		match self {
			SendPacket(packet) => packet.control_type(),
			_ => None,
		}
	}
}

impl Engine {
	/// The counters.
	fn stats(&self) -> SocketStatistics {
		self.snapshot(self.settings.socket_start_time)
	}

	/// Run the timers due at `now` and take one thing for the driver to do.
	fn turn(&mut self, now: Instant) -> Action {
		self.run_timers(now);
		if let Some(packet) = self.next_packet(now) {
			SendPacket(packet)
		} else if !self.is_open() {
			Action::Close
		} else if let Some(data) = self.next_data(now) {
			ReleaseData(data)
		} else {
			WaitForData(self.next_timer(now, None) - now)
		}
	}

	/// Whether the connection is closed once the timers due at `now` ran.
	fn ends_by(&mut self, now: Instant) -> bool {
		self.run_timers(now);
		!self.is_open()
	}

	/// Take `packet` from the peer.
	fn hear(&mut self, now: Instant, packet: Packet) {
		self.handle(now, Ok(packet), remote_addr());
	}

	/// [`hear`](Self::hear) `packet`, then take a [`turn`](Self::turn).
	fn answer(&mut self, now: Instant, packet: Packet) -> Action {
		self.hear(now, packet);
		self.turn(now)
	}

	/// Close, then take a [`turn`](Self::turn).
	fn finish(&mut self, now: Instant) -> Action {
		self.close(now);
		self.turn(now)
	}
}

fn new_connection(now: Instant) -> Opened {
	Opened {
		settings: ConnectionSettings {
			remote: remote_addr(),
			remote_sockid: remote_sockid(),
			local_sockid: local_sockid(),
			peer_last_seen: now,
			peer_too_late_packet_drop: true,
			socket_start_time: now,
			peer_clock: TimeBase::new(now),
			rtt: Duration::default(),
			init_seq_num: SeqNumber::new_truncate(0),
			max_payload_size: PacketSize(1316),
			max_recv_payload_size: PacketSize(1456),
			max_flow_size: PacketCount(8192),
			send_tsbpd_latency: TSBPD,
			recv_tsbpd_latency: TSBPD,
			recv_buffer_size: PacketCount(1024),
			send_buffer_size: PacketCount(1024),
			peer_idle_timeout: Duration::from_secs(5),
			too_late_packet_drop: true,
		},
		cipher: None,
		response: None,
	}
}

fn media(seq: SeqNumber, payload: &'static [u8]) -> Packet {
	Data(DataPacket {
		dest_sockid: local_sockid(),
		seq_number: seq,
		message_number: MsgNumber(seq.0),
		message_loc: PacketLocation::ONLY,
		in_order_delivery: false,
		retransmitted: false,
		encryption: DataEncryption::None,
		timestamp: TimeStamp::MIN,
		payload: Bytes::from_static(payload),
	})
}

#[test]
fn an_orphan_before_first_read_does_not_hide_playout() {
	use crate::{Connection, Event, Received};
	let now = Instant::ZERO;
	let mut config = new_connection(now);
	config.settings.too_late_packet_drop = false;
	// Playout precedes the first full ACK.
	let latency = Timers::SYN / 2;
	config.settings.recv_tsbpd_latency = latency;
	let mut connection = Connection::opened(now, None, config);
	assert_matches!(connection.poll_event(), Some(Event::Connected(_)));
	let Data(mut orphan) = media(SeqNumber(0), b"orphan") else {
		unreachable!()
	};
	orphan.message_loc = PacketLocation::LAST;
	for packet in [Data(orphan), media(SeqNumber(1), b"valid")] {
		connection.handle(
			now,
			Received {
				remote: remote_addr(),
				local: None,
				packet: Ok(packet),
			},
		);
	}
	let due = now.saturating_add(latency);
	assert_eq!(connection.poll_timeout(), Some(due));
	assert_eq!(connection.poll_recv(due), Some((now, Bytes::from_static(b"valid"))));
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
				let mut c = Engine::new(config);
				if occupied {
					c.hear(now, media(base, b"first"));
				}
				let action = c.answer(now, media(base + offset, b"last"));
				if offset == 3 {
					assert_matches!(action.said(), Some(Nak(_)));
					assert_eq!(c.stats().rx_unique_data, 1 + u64::from(occupied));
				} else if !occupied && late_drop {
					assert_matches!(action, WaitForData(_));
					assert_eq!(
						c.next_data(now.saturating_add(TSBPD)).map(|m| m.1),
						Some(Bytes::from_static(b"last"))
					);
					assert_eq!(c.stats().rx_rejected_data, 0);
					assert_eq!(c.stats().rx_dropped_data, u64::from(offset));
					continue;
				} else {
					assert_matches!(action, WaitForData(_));
					assert_eq!(
						c.next_data(now.saturating_add(TSBPD)).map(|m| m.1),
						occupied.then(|| Bytes::from_static(b"first"))
					);
				}
				assert_eq!(c.stats().rx_rejected_data, u64::from(offset >= 4));
				assert_eq!(c.stats().rx_dropped_data, 0);
			}
		}
	}
}

/// A peer's junk is counted and ignored rather than logged above debug.
#[test]
fn junk_is_counted() {
	let now = Instant::ZERO;
	let mut c = Engine::new(new_connection(now));
	let packet = media(SeqNumber::new_truncate(0), b"elsewhere");
	c.handle(now, Ok(packet), ([127, 0, 0, 1], 9999).into());
	let mut packet = media(SeqNumber::new_truncate(0), b"another socket");
	if let Data(data) = &mut packet {
		data.dest_sockid = SocketId(7);
	}
	c.hear(now, packet);
	c.handle(now, Err(PacketParseError::NotEnoughData), remote_addr());

	assert_eq!(c.stats().rx_unsolicited, 2);
	assert_eq!(c.stats().rx_parse_errors, 1);
	assert_eq!(c.stats().rx_all_packets, 0);
	assert!(c.is_open());
}

/// A data packet larger than the negotiated MSS allows is refused before it takes a slot.
#[test]
fn an_oversized_payload_is_refused() {
	let now = Instant::ZERO;
	let mut c = Engine::new(new_connection(now));
	static OVERSIZED: [u8; 1457] = [0; 1457];
	c.hear(now, media(SeqNumber(0), &OVERSIZED));
	assert_eq!(c.stats().rx_rejected_data, 1);
	assert_eq!(c.stats().rx_unique_data, 0);
	c.hear(now, media(SeqNumber(0), &OVERSIZED[..1456]));
	assert_eq!(c.stats().rx_unique_data, 1);
}

#[test]
fn idle_ends_network_input_while_local_playout_drains() {
	let now = Instant::ZERO;
	for shutdown in [false, true] {
		let mut config = new_connection(now);
		let latency = Duration::from_secs(8);
		config.settings.recv_tsbpd_latency = latency;
		let idle = now.saturating_add(config.settings.peer_idle_timeout);
		let mut c = Engine::new(config);
		c.hear(now, media(SeqNumber(0), b"final"));
		assert_eq!(c.close_cause(), None);
		if shutdown {
			c.hear(
				now,
				Packet::from(ControlPacket {
					timestamp: TimeStamp::MIN,
					dest_sockid: local_sockid(),
					control_type: Shutdown,
				}),
			);
		}
		assert_eq!(c.close_cause(), shutdown.then_some(Reason::Shutdown));
		c.run_timers(idle);
		let cause = if shutdown { Reason::Shutdown } else { Reason::PeerIdle };
		assert_eq!(c.close_cause(), Some(cause));
		c.hear(idle, media(SeqNumber(1), b"expired"));
		assert_eq!(c.stats().rx_unique_data, 1);
		let release = now.saturating_add(latency);
		assert_eq!(c.next_timer(idle, None), release);
		assert!(c.next_data(idle).is_none());
		assert_eq!(c.next_data(release).unwrap().1, &b"final"[..]);
		assert!(c.ends_by(release));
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
		let mut c = Engine::new(config);
		c.hear(now, media(SeqNumber(0), b"whole"));
		// Packet 1 is lost, and packet 2 starts a message that never ends.
		let Data(mut unfinished) = media(SeqNumber(2), b"unfinished") else {
			unreachable!()
		};
		unfinished.message_loc = PacketLocation::FIRST;
		unfinished.timestamp = TimeStamp::MIN + latency * 100;
		c.hear(now, Data(unfinished));

		c.run_timers(idle);
		assert_eq!(c.close_cause(), Some(Reason::PeerIdle));
		assert_eq!(c.stats().rx_dropped_data, 2);
		let release = now.saturating_add(latency);
		assert_eq!(c.next_timer(idle, None), release);
		assert_eq!(c.next_data(release).unwrap().1, &b"whole"[..]);
		assert!(c.next_data(release).is_none());
		assert!(c.ends_by(release));
	}
}

#[test]
fn local_close_survives_peer_idle_during_flush() {
	let now = Instant::ZERO;
	let mut c = Engine::new(new_connection(now));
	c.send(now, now, Bytes::from_static(b"pending"));
	c.finish(now);
	assert!(c.is_open());
	assert_eq!(c.close_cause(), Some(Reason::Local));
	let idle = now.saturating_add(c.settings().peer_idle_timeout);
	c.run_timers(idle);
	assert!(c.ends_by(idle));
	assert_eq!(c.close_cause(), Some(Reason::Local));
}

#[test]
fn a_lost_socket_and_an_abort_have_distinct_causes() {
	let now = Instant::ZERO;
	let mut c = Engine::new(new_connection(now));
	c.disconnect(now);
	assert_eq!(c.turn(now), Action::Close);
	assert_eq!(c.close_cause(), Some(Reason::Socket));

	let mut c = Engine::new(new_connection(now));
	c.abort(now, api::Cause::Aborted);
	assert!(!c.is_open());
	assert_eq!(c.close_cause(), Some(Reason::Aborted));
}

/// Opens a sender and sends `count` empty payloads, numbered from 2.
fn send_payloads(count: u32) -> (Engine, Instant) {
	let start = Instant::ZERO;
	let mut config = new_connection(start);
	config.settings.init_seq_num = SeqNumber(2);
	let mut connection = Engine::new(config);
	let mut now = start;
	for _ in 0..count {
		connection.send(now, start, Bytes::new());
	}
	for _ in 0..count {
		now = now.saturating_add(SND);
		assert_matches!(connection.turn(now), SendPacket(Data(_)));
	}
	(connection, now)
}

fn full_ack(acked: u32, rtt: Duration, full_ack: FullAckSeqNumber) -> Packet {
	Packet::from(ControlPacket {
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
	assert_eq!(connection.stats().tx_average_rtt, None);

	for (acked, rtt, full, reported) in [
		(3, 40, FullAckSeqNumber::INITIAL, 40),
		(4, 50, FullAckSeqNumber::INITIAL + 1, 50),
		(4, 70, FullAckSeqNumber::INITIAL + 1, 50),
	] {
		let packet = full_ack(acked, rtt * MILLIS, full);
		assert_matches!(connection.answer(now, packet).said(), Some(Ack2(_)));
		assert_eq!(connection.stats().tx_average_rtt, Some(reported * MILLIS));
	}
}

/// A snapshot taken between repairs counts only what left.
#[test]
fn queued_retransmissions_are_not_counted_yet() {
	let (mut connection, now) = send_payloads(3);
	let nak = Packet::from(ControlPacket {
		timestamp: TimeStamp::MIN,
		dest_sockid: SocketId(2),
		control_type: Nak((SeqNumber(2)..SeqNumber(5)).into()),
	});
	connection.hear(now, nak);
	connection.run_timers(now);
	assert_eq!(connection.stats().tx_retransmit_data, 0);
	assert_matches!(
		connection.turn(now.saturating_add(3 * SND)),
		SendPacket(Data(DataPacket {
			retransmitted: true,
			..
		}))
	);
	let stats = connection.stats();
	assert_eq!(stats.tx_data, 4);
	assert_eq!(stats.tx_unique_data, 3);
	assert_eq!(stats.tx_retransmit_data, 1);
	assert_eq!(stats.tx_retransmit_bytes, stats.tx_bytes / 4);
}

/// A driver with no room for released data isn't woken by a message waiting for that room.
#[test]
fn a_full_driver_sleeps_through_a_waiting_message() {
	let start = Instant::ZERO;
	let mut sender = Engine::new(new_connection(start));
	let mut receiver = Engine::new(new_connection(start));

	sender.send(start, start, Bytes::from_static(b"payload"));
	let now = start.saturating_add(SND);
	let SendPacket(packet) = sender.turn(now) else {
		panic!("the payload goes out once the send period passes");
	};
	receiver.hear(now, packet);

	let now = now.saturating_add(TSBPD * 2);
	receiver.run_timers(now);
	assert_eq!(receiver.next_timer(now, None), now, "the message is due");
	assert!(receiver.next_timer(now, Some(now)) > now);
	assert!(receiver.next_data(now).is_some());
}

#[test]
fn too_late_packet_drop() {
	let start = Instant::ZERO;
	let mut connection = Engine::new(new_connection(start));

	let mut now = start;
	assert_matches!(connection.turn(now), WaitForData(_));
	connection.send(now, start, Bytes::new());
	connection.send(now, start, Bytes::new());
	now = now.saturating_add(SND);
	assert_matches!(
		connection.turn(now),
		SendPacket(Data(DataPacket { seq_number, retransmitted: false, .. })) if seq_number.0 == 0
	);
	assert_matches!(
		connection.turn(now),
		SendPacket(Data(DataPacket {seq_number, retransmitted: false, ..})) if seq_number.0 == 1
	);

	// An active peer can still receive both repairs in the same turn.
	now = now.saturating_add(TSBPD);
	connection.hear(
		now,
		Packet::from(ControlPacket {
			timestamp: TimeStamp::MIN,
			dest_sockid: local_sockid(),
			control_type: KeepAlive,
		}),
	);
	assert_matches!(
		connection.turn(now),
		SendPacket(Data(DataPacket {seq_number, retransmitted: true, ..})) if seq_number.0 == 0
	);

	assert_matches!(
		connection.turn(now),
		SendPacket(Data(DataPacket {seq_number, retransmitted: true, ..})) if seq_number.0 == 1
	);

	assert_matches!(connection.turn(now), WaitForData(_));

	now = now.saturating_add(TSBPD / 4); // TSBPD * 1.25
	connection.run_timers(now);
	assert_eq!(connection.stats().tx_dropped_data, 2);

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
		connection.answer(
			now,
			Packet::from(ControlPacket {
				timestamp: TimeStamp::MIN + SND + TSBPD + TSBPD / 4,
				dest_sockid: remote_sockid(),
				control_type: Nak((SeqNumber(0)..SeqNumber(2)).into()),
			})
		),
		SendPacket(Packet::from(ControlPacket {
			timestamp: TimeStamp::MIN + SND + TSBPD + TSBPD / 4,
			dest_sockid: remote_sockid(),
			control_type: DropRequest {
				msg_to_drop: MsgNumber(0),
				first: SeqNumber(0),
				last: SeqNumber(1)
			}
		}))
	);
}

/// Send one payload at the first send period and return when it went out.
fn send_one(c: &mut Engine, start: Instant) -> Instant {
	c.send(start, start, Bytes::from_static(b"payload"));
	let now = start.saturating_add(SND);
	assert_matches!(
		c.turn(now),
		SendPacket(Data(DataPacket {
			retransmitted: false,
			..
		}))
	);
	now
}

/// With no loss to report, nothing but the retransmission timeout wakes a sender holding an
/// unacknowledged packet, and polling at that exact instant resends it.
#[test]
fn a_retransmission_timeout_wakes_the_driver() {
	let start = Instant::ZERO;
	let mut c = Engine::new(new_connection(start));
	let sent = send_one(&mut c, start);
	// With no RTT measured, the timeout is mean + 4 * variance + 2 * SYN.
	assert_eq!(c.turn(sent), WaitForData(2 * Timers::SYN));
	let rto = sent.saturating_add(2 * Timers::SYN);
	assert_matches!(
		c.turn(rto),
		SendPacket(Data(DataPacket {
			retransmitted: true,
			..
		}))
	);
}

/// Flush all packets with a full ACK that updates the RTT while closing.
fn acknowledged_tail(mut config: Opened, start: Instant, origins: &[Instant]) -> (Engine, Instant) {
	config.settings.peer_too_late_packet_drop = false;
	let mut c = Engine::new(config);
	for &origin in origins {
		c.send(start, origin, Bytes::from_static(b"tail"));
	}
	c.close(start);
	let mut sent = start;
	for _ in origins {
		sent = sent.saturating_add(SND);
		assert_matches!(c.turn(sent), SendPacket(Data(_)));
	}
	let ack = full_ack(origins.len() as u32, 40 * MILLIS, FullAckSeqNumber::INITIAL);
	assert_matches!(c.answer(sent, ack).said(), Some(Ack2(_)));
	(c, sent)
}

fn assert_shutdown_at(config: Opened, start: Instant, origins: &[Instant], expected: Instant) {
	let (mut c, mut now) = acknowledged_tail(config, start, origins);
	loop {
		match c.turn(now) {
			WaitForData(wait) => {
				assert!(!wait.is_zero(), "spun at {now:?}");
				now = now.saturating_add(wait);
				assert!(now <= expected);
			}
			SendPacket(Control(control)) if control.control_type == KeepAlive => {}
			SendPacket(Control(control)) if control.control_type == Shutdown => break,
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

/// A connection on a quiet link wakes its driver for nothing but the keepalive it owes each second.
#[test]
fn a_quiet_connection_sleeps_between_keepalives() {
	let start = Instant::ZERO;
	let mut config = new_connection(start);
	config.settings.peer_idle_timeout = Duration::from_secs(60);
	let mut c = Engine::new(config);

	let mut now = start;
	let mut wakes = 0;
	while now < start.saturating_add(Duration::from_secs(30)) {
		c.run_timers(now);
		while c.next_packet(now).is_some() {}
		let next = c.next_timer(now, None);
		assert!(next > now, "spun at {now:?}");
		now = next;
		wakes += 1;
	}
	assert!(wakes <= 31, "woke {wakes} times");
}

/// A NAK reports no more losses than fit a segment's payload, so a burst of scattered losses
/// takes several NAKs rather than one the network can't carry.
#[test]
fn a_nak_fits_the_negotiated_segment() {
	let start = Instant::ZERO;
	let mut c = Engine::new(new_connection(start));
	// Every other packet lost: one loss list entry each.
	for n in 0..1000 {
		c.hear(start, media(SeqNumber(2 * n), b""));
	}
	while c.next_packet(start).is_some() {}

	let largest = media(SeqNumber(0), &[0; 1456]).wire_size();
	let now = start.saturating_add(Duration::from_millis(100));
	let mut reported = 0;
	loop {
		c.run_timers(now);
		let Some(packet) = c.next_packet(now) else {
			break;
		};
		if let Some(Nak(losses)) = packet.control().map(|control| &control.control_type) {
			assert!(packet.wire_size() <= largest, "{} bytes", packet.wire_size());
			reported += losses.0.len();
		}
	}
	assert_eq!(reported, 1456 / 4, "one full NAK this period");
}

/// Repeated NAKs retire each dropped gap within the reply budget, so a receiver that waits
/// for its losses releases what is behind them. Once it acknowledges them, or where nothing was
/// ever sent, the same NAK gets no answer: a peer can't draw drop requests for packets it can't
/// miss.
#[test]
fn drop_requests_answer_only_packets_the_peer_can_miss() {
	const LOST: u32 = 1456 / 4;
	let mut now = Instant::ZERO;
	let mut sender = Engine::new(new_connection(now));
	let mut config = new_connection(now);
	config.settings.too_late_packet_drop = false;
	let mut receiver = Engine::new(config);

	// Every other packet is lost however often it is sent, and the sender hears nothing back.
	let mut unsent = 2 * LOST;
	while sender.stats().tx_dropped_data < u64::from(2 * LOST) {
		now = now.saturating_add(Duration::from_millis(1));
		if unsent > 0 {
			sender.send(now, now, Bytes::from_static(b"payload"));
			unsent -= 1;
		}
		sender.run_timers(now);
		while let Some(packet) = sender.next_packet(now) {
			if matches!(&packet, Data(data) if data.seq_number.0 % 2 == 1) {
				receiver.hear(now, packet);
			}
		}
	}
	while receiver.next_packet(now).is_some() {}
	assert_eq!(receiver.stats().rx_unique_data, u64::from(LOST));

	// Hold output back across many NAKs naming disjoint sets of gaps.
	// Even in aggregate the replies fit one negotiated segment.
	let segment = sender.settings.max_recv_payload_size.0 as usize + Packet::HEADER_SIZE as usize;
	for n in 0..LOST {
		let seq = SeqNumber(2 * n);
		sender.hear(
			now,
			Packet::from(ControlPacket {
				timestamp: TimeStamp::MIN,
				dest_sockid: local_sockid(),
				control_type: Nak([seq].iter().collect()),
			}),
		);
	}
	sender.assert_bounded();
	let mut replies = 0;
	while let Some(packet) = sender.next_packet(now) {
		assert_matches!(packet.control().map(|c| &c.control_type), Some(DropRequest { .. }));
		replies += packet.wire_size();
	}
	assert!(replies <= segment && replies + DROP_REQUEST_SIZE > segment);

	let drop_requests = |connection: &mut Engine, now, nak: &CompressedLossList| {
		let nak = ControlPacket {
			timestamp: TimeStamp::from_micros(0),
			dest_sockid: SocketId(2),
			control_type: Nak(nak.clone()),
		};
		connection.hear(now, nak.into());
		std::iter::from_fn(|| connection.next_packet(now))
			.filter(|packet| {
				packet
					.control()
					.is_some_and(|c| matches!(c.control_type, DropRequest { .. }))
			})
			.collect::<Vec<_>>()
	};
	let mut naks = Vec::new();
	while receiver.stats().rx_dropped_data < u64::from(LOST) {
		let before = receiver.stats().rx_dropped_data;
		assert!(naks.len() < LOST as usize, "every NAK must retire at least one gap");
		now = now.saturating_add(Duration::from_millis(10));
		receiver.run_timers(now);
		while let Some(packet) = receiver.next_packet(now) {
			let Some(Nak(nak)) = packet.control().map(|control| &control.control_type) else {
				sender.hear(now, packet);
				continue;
			};
			let answers = drop_requests(&mut sender, now, nak);
			let limit = (packet.wire_size() / DROP_REQUEST_SIZE).max(1);
			assert_eq!(answers.len(), limit.min(nak.iter_ranges().count()));
			for (answer, expected) in answers.iter().zip(nak.iter_ranges()) {
				let DropRequest { first, last, .. } = &answer.control().unwrap().control_type else {
					unreachable!()
				};
				assert_eq!((*first, *last), expected, "only gaps the NAK names");
			}
			for answer in answers {
				receiver.hear(now, answer);
			}
			assert!(receiver.stats().rx_dropped_data > before);
			naks.push(nak.clone());
		}
	}
	let released = std::iter::from_fn(|| receiver.next_data(now)).count();
	assert_eq!(released, LOST as usize, "every packet received is released");

	// The receiver acknowledges past its losses, and the sender drops nothing more.
	for _ in 0..10 {
		now = now.saturating_add(Duration::from_millis(10));
		receiver.run_timers(now);
		while let Some(packet) = receiver.next_packet(now) {
			sender.hear(now, packet);
		}
	}
	let mut silent = Engine::new(new_connection(now));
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
	let mut c = Engine::new(new_connection(start));
	c.hear(start, media(SeqNumber(0), b"last"));
	c.close(start);

	let mut now = start;
	let mut released = false;
	loop {
		match c.turn(now) {
			Action::Close => break,
			ReleaseData(_) => released = true,
			SendPacket(_) => {}
			WaitForData(wait) => now = now.saturating_add(wait),
		}
	}
	assert!(released);
	assert_eq!(now, start.saturating_add(TSBPD), "closed as the media is released");
}

/// A split driver can spend one bounded burst after idling.
#[test]
fn a_split_driver_keeps_pacing_after_idling() {
	let start = Instant::ZERO;
	let mut c = Engine::new(new_connection(start));
	let sent = |c: &mut Engine, now: Instant| {
		c.run_timers(now);
		std::iter::from_fn(|| c.next_packet(now))
			.filter(|p| matches!(p, Data(_)))
			.count()
	};
	c.send(start, start, Bytes::from_static(b"first"));
	assert_eq!(sent(&mut c, start.saturating_add(SND)), 1);

	let frame = start.saturating_add(11 * SND);
	for _ in 0..10 {
		c.send(frame, frame, Bytes::from_static(b"frame"));
	}
	assert_eq!(sent(&mut c, frame), BURST as usize);
	assert_eq!(sent(&mut c, frame), 0);
	let next = frame.saturating_add(Duration::from_micros(40));
	assert_eq!(c.next_timer(frame, None), next);
	assert_eq!(sent(&mut c, next), 4);
}

/// Whether the clock moved, once `heard` takes two windows of samples that arrive 50 ms late, each given
/// when it arrives and the peer's stamp.
fn drifts(mut heard: impl FnMut(&mut Engine, Instant, TimeStamp)) -> bool {
	let start = Instant::ZERO;
	let mut c = Engine::new(new_connection(start));
	for sample in 0..2_000 {
		let sent = SND * sample;
		let now = start.saturating_add(sent + Duration::from_millis(50));
		heard(&mut c, now, TimeStamp::MIN + sent);
		while c.next_packet(now).is_some() {}
	}
	assert!(c.is_open());
	c.stats().rx_clock_adjustments > 0
}

/// Only an ACK2 that answers our ACK and a keepalive say how the peer's clock drifts. Any other packet
/// can be a late copy, which says only when it was sent.
#[test]
fn only_a_keepalive_or_a_matched_ack2_samples_drift() {
	let repeat = |control_type: ControlTypes| {
		drifts(|c, now, timestamp| {
			let control_type = control_type.clone();
			let dest_sockid = local_sockid();
			c.hear(
				now,
				Packet::from(ControlPacket {
					timestamp,
					dest_sockid,
					control_type,
				}),
			);
		})
	};
	assert!(repeat(KeepAlive));

	let induction = HandshakeControlInfo {
		init_seq_num: SeqNumber(0),
		max_segment_size: PacketSize(1500),
		max_flow_size: PacketCount(8192),
		shake_type: ShakeType::Induction,
		socket_id: remote_sockid(),
		syn_cookie: 0,
		peer_addr: localhost(),
		info: HandshakeVsInfo::V5(HsV5Info::default()),
	};
	let conclusion = HandshakeControlInfo {
		shake_type: ShakeType::Conclusion,
		..induction.clone()
	};
	for control_type in [
		Handshake(induction),
		Handshake(conclusion),
		Ack2(FullAckSeqNumber::INITIAL),
		Ack(Acknowledgement::Lite(SeqNumber(0))),
		CongestionWarning,
	] {
		assert!(!repeat(control_type.clone()), "{control_type:?}");
	}

	// Each packet is acknowledged, and a copy of its ACK2 follows the ACK2.
	let mut next = SeqNumber(0);
	assert!(drifts(|c, now, timestamp| {
		let mut packet = media(next, b"media");
		next += 1;
		if let Data(data) = &mut packet {
			data.timestamp = timestamp;
		}
		c.hear(now, packet);
		while c.next_data(now).is_some() {}
		if let Some(ack) = c.receiver.arq.on_full_ack_event(now) {
			c.queue(now, Ack(ack));
		}
		let ack = std::iter::from_fn(|| c.next_packet(now)).find_map(|packet| match packet.control_type() {
			Some(Ack(Acknowledgement::Full(_, _, ack))) => Some(ack),
			_ => None,
		});
		let ack2 = |control_type| {
			Packet::from(ControlPacket {
				timestamp,
				dest_sockid: local_sockid(),
				control_type,
			})
		};
		let ack = Ack2(ack.expect("new media is acknowledged"));
		for _ in 0..2 {
			let copy = ack2(ack.clone());
			c.hear(now, copy);
		}
	}));
}

#[test]
fn both_handshake_paths_share_one_throttled_reply() {
	let start = Instant::ZERO;
	let mut config = new_connection(start);
	let mut request = HandshakeControlInfo {
		init_seq_num: config.settings.init_seq_num,
		max_segment_size: PacketSize(1500),
		max_flow_size: PacketCount(8192),
		shake_type: ShakeType::Conclusion,
		socket_id: remote_sockid(),
		syn_cookie: 7,
		peer_addr: localhost(),
		info: HandshakeVsInfo::V5(HsV5Info::default()),
	};
	let mut response = request.clone();
	response.info = HandshakeVsInfo::V5(HsV5Info {
		sid: Some("x".repeat(512)),
		..HsV5Info::default()
	});
	config.response = Some(response);
	let mut c = Engine::new(config);
	// Half the interval at which a caller repeats its handshake.
	let retry = Duration::from_millis(50);
	for round in 0..3 {
		let now = start.saturating_add(round * retry);
		for id in [SocketId(0), local_sockid()].into_iter().cycle().take(100) {
			request.shake_type = if id == SocketId(0) {
				ShakeType::Conclusion
			} else {
				ShakeType::Induction
			};
			c.hear(
				now,
				Packet::from(ControlPacket {
					timestamp: TimeStamp::MIN,
					dest_sockid: id,
					control_type: Handshake(request.clone()),
				}),
			);
			c.assert_bounded();
		}
		assert_matches!(c.next_packet(now).and_then(Packet::control_type), Some(Handshake(_)));
		assert_eq!(c.next_packet(now), None);
		let early = now.saturating_add(retry - MILLIS);
		for id in [SocketId(0), local_sockid()] {
			request.shake_type = ShakeType::Conclusion;
			c.hear(
				early,
				Packet::from(ControlPacket {
					timestamp: TimeStamp::MIN,
					dest_sockid: id,
					control_type: Handshake(request.clone()),
				}),
			);
			assert_eq!(c.next_packet(early), None);
		}
	}
}

#[test]
fn blocked_timeout_does_not_spin_or_postpone_keepalive() {
	let mut c = Engine::new(new_connection(Instant::ZERO));
	let sent = send_one(&mut c, Instant::ZERO);
	let deadline = sent.saturating_add(Duration::from_secs(1));
	let mut buf = Vec::new();
	let rto = sent.saturating_add(2 * Timers::SYN);
	assert_eq!(c.next_timer(sent, None), rto);
	c.run_timers(rto);
	assert_eq!(c.transmit(rto, 0, usize::MAX, &mut buf), None);
	assert_eq!(c.next_timer(rto, None), deadline);
	c.run_timers(deadline);
	assert_eq!(c.transmit(deadline, 0, usize::MAX, &mut buf), Some(0));
	assert_matches!(
		Packet::parse(&mut &buf[..], false).unwrap().control_type(),
		Some(KeepAlive)
	);
	assert_eq!(c.stats().tx_retransmit_data, 0);
}

#[test]
fn fresh_gaps_survive_a_periodic_report_in_the_same_turn() {
	let mut opened = new_connection(Instant::ZERO);
	opened.settings.rtt = 40 * MILLIS;
	let mut c = Engine::new(opened);
	c.hear(Instant::ZERO, media(SeqNumber(1), b"old"));
	assert_matches!(
		c.next_packet(Instant::ZERO).and_then(Packet::control_type),
		Some(Nak(_))
	);

	let now = Instant::from_elapsed(100 * MILLIS);
	c.hear(now, media(SeqNumber(3), b"new"));
	c.hear(now, media(SeqNumber(7), b"another"));
	c.run_timers(now);
	let mut gaps = Vec::new();
	while let Some(packet) = c.next_packet(now) {
		if let Some(Nak(nak)) = packet.control_type() {
			gaps.extend(nak.iter_ranges().map(|(first, last)| (first.0, last.0)));
		}
	}
	gaps.sort_unstable();
	assert_eq!(gaps, [(0, 0), (2, 2), (4, 6)]);
}

#[test]
fn repairs_alone_wake_for_a_batch() {
	let now = Instant::ZERO;
	let mut c = Engine::new(new_connection(now));
	for _ in 0..12 {
		c.send(now, now, Bytes::from_static(b"lost"));
	}
	let drain = |c: &mut Engine, now| std::iter::from_fn(|| c.next_packet(now)).count();
	let tick = Duration::from_micros(60);
	assert_eq!(drain(&mut c, now), 6);
	assert_eq!(drain(&mut c, now.saturating_add(tick)), 6);
	let now = now.saturating_add(MILLIS);
	c.hear(
		now,
		Packet::from(ControlPacket {
			timestamp: TimeStamp::MIN,
			dest_sockid: local_sockid(),
			control_type: Nak((SeqNumber(0)..SeqNumber(12)).into()),
		}),
	);
	assert_eq!(drain(&mut c, now), 6);
	assert_eq!(c.next_timer(now, None), now.saturating_add(tick));
	assert_eq!(drain(&mut c, now.saturating_add(tick)), 6);
	assert_eq!(c.stats().tx_retransmit_data, 12);
}

#[test]
fn blocked_repairs_leave_no_backlog_credit_for_fresh_media() {
	let mut c = Engine::new(new_connection(Instant::ZERO));
	let queue = |c: &mut Engine, now| {
		for _ in 0..30 {
			c.send(now, now, Bytes::from_static(b"payload"));
		}
	};
	let drain = |c: &mut Engine, now| std::iter::from_fn(|| c.transmit(now, 0, usize::MAX, &mut Vec::new())).count();
	queue(&mut c, Instant::ZERO);
	assert_eq!(drain(&mut c, Instant::ZERO), 6);
	assert_eq!(drain(&mut c, Instant::from_elapsed(MILLIS)), 24);
	let now = Instant::from_elapsed(2 * MILLIS);
	c.hear(
		now,
		Packet::from(ControlPacket {
			timestamp: TimeStamp::MIN,
			dest_sockid: local_sockid(),
			control_type: Nak((SeqNumber(0)..SeqNumber(30)).into()),
		}),
	);
	assert_eq!(c.transmit(now, 0, usize::MAX, &mut Vec::new()), None);
	assert_eq!(c.next_timer(now, None), Instant::from_elapsed(2 * Timers::SYN));
	let now = now.saturating_add(4 * MILLIS);
	queue(&mut c, now);
	assert_eq!(drain(&mut c, now), BURST as usize);
	assert_eq!(c.stats().tx_retransmit_data, 0);
}

#[test]
fn a_refill_sends_pending_and_new_naks_before_timeout() {
	let mut c = Engine::new(new_connection(Instant::ZERO));
	for _ in 0..4 {
		c.send(Instant::ZERO, Instant::ZERO, Bytes::from_static(b"data"));
		assert_matches!(c.next_packet(Instant::ZERO), Some(Data(_)));
	}
	let now = Instant::from_elapsed(MILLIS);
	let nak = |seq| {
		Packet::from(ControlPacket {
			timestamp: TimeStamp::MIN,
			dest_sockid: local_sockid(),
			control_type: Nak([SeqNumber(seq)].iter().collect()),
		})
	};
	c.hear(now, nak(2));
	let mut buf = Vec::new();
	assert_eq!(c.transmit(now, 0, usize::MAX, &mut buf), None);
	c.hear(now, nak(1));
	assert_eq!(c.next_timer(now, None), Instant::from_elapsed(2 * Timers::SYN));
	for seq in [1, 2] {
		buf.clear();
		assert_eq!(c.transmit(now, 4, usize::MAX, &mut buf), Some(4));
		let Data(packet) = Packet::parse(&mut &buf[..], false).unwrap() else {
			panic!("expected repair")
		};
		assert_eq!(packet.seq_number, SeqNumber(seq));
		assert!(packet.retransmitted);
	}
	assert_eq!(c.next_packet(now), None);
}

#[test]
fn a_smaller_ack_window_retires_catch_up_credit_before_a_nak() {
	let mut c = Engine::new(new_connection(Instant::ZERO));
	for _ in 0..60 {
		c.send(Instant::ZERO, Instant::ZERO, Bytes::from_static(b"data"));
	}
	let now = Instant::from_elapsed(MILLIS);
	for at in [Instant::ZERO, now] {
		for _ in 0..BURST {
			assert_matches!(c.next_packet(at), Some(Data(_)));
		}
	}
	// Cut off the backlog of fresh data, then request repairs before
	// another transmit poll. The old window cannot pay for the repairs.
	let mut ack = full_ack(0, MILLIS, FullAckSeqNumber::INITIAL);
	let Control(control) = &mut ack else { unreachable!() };
	let Ack(Acknowledgement::Full(_, stats, _)) = &mut control.control_type else {
		unreachable!()
	};
	stats.buffer_available = 1;
	c.hear(now, ack);
	c.hear(
		now,
		Packet::from(ControlPacket {
			timestamp: TimeStamp::MIN,
			dest_sockid: local_sockid(),
			control_type: Nak((SeqNumber(0)..SeqNumber(2 * BURST)).into()),
		}),
	);
	assert_matches!(c.next_packet(now).and_then(Packet::control_type), Some(Ack2(_)));
	assert_eq!(std::iter::from_fn(|| c.next_packet(now)).count(), BURST as usize);
	assert_eq!(c.stats().tx_retransmit_data, u64::from(BURST));
}
