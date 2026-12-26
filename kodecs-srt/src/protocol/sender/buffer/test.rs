use super::*;

use std::time::Duration;

use crate::Instant;

use bytes::Bytes;

use crate::{
	options::{PacketCount, PacketSize},
	protocol::time::TimeBase,
};

const MILLIS: Duration = Duration::from_millis(1);
const TSBPD: Duration = Duration::from_secs(2);

fn at(elapsed: Duration) -> Instant {
	Instant::from_elapsed(elapsed)
}

fn new_settings() -> ConnectionSettings {
	ConnectionSettings {
		remote: ([127, 0, 0, 1], 2223).into(),
		remote_sockid: SocketId(2),
		local_sockid: SocketId(2),
		peer_last_seen: Instant::ZERO,
		peer_too_late_packet_drop: true,
		socket_start_time: Instant::ZERO,
		peer_clock: TimeBase::new(Instant::ZERO),
		rtt: Duration::default(),
		init_seq_num: SeqNumber::new_truncate(0),
		max_payload_size: PacketSize(1316),
		max_recv_payload_size: PacketSize(1456),
		max_flow_size: PacketCount(8192),
		send_tsbpd_latency: TSBPD,
		recv_tsbpd_latency: TSBPD,
		recv_buffer_size: PacketCount(8196),
		send_buffer_size: PacketCount(8196),
		peer_idle_timeout: Duration::from_secs(5),
		too_late_packet_drop: true,
	}
}

fn test_data_packet(n: u32, retransmitted: bool) -> DataPacket {
	DataPacket {
		seq_number: SeqNumber(n),
		message_loc: PacketLocation::ONLY,
		in_order_delivery: false,
		encryption: DataEncryption::None,
		message_number: MsgNumber(n / 2),
		timestamp: TimeStamp::MIN + n * MILLIS,
		dest_sockid: SocketId(2),
		payload: Bytes::new(),
		retransmitted,
	}
}

/// The wire bytes of `count` test packets.
fn wire(count: u64) -> ByteCount {
	ByteCount(count * test_data_packet(0, false).wire_size() as u64)
}

impl SendBuffer {
	fn take(&mut self, now: Instant) -> Option<DataPacket> {
		match self.transmit(now, None, u64::MAX, usize::MAX) {
			Action::Data(packet) => Some(packet.clone()),
			Action::Idle => None,
			action => panic!("expected media or idle, got {action:?}"),
		}
	}

	fn drain(&mut self, now: Instant) -> Vec<DataPacket> {
		std::iter::from_fn(|| self.take(now)).collect()
	}
}

#[test]
fn queued_plaintext_rotates_at_send_and_retains_retransmittable_keys() {
	use crate::{options::*, protocol::encryption::Decryption, settings::*};
	let encryption = Encryption {
		passphrase: Passphrase::try_from("window test".to_owned()).unwrap(),
		key_size: KeySize::AES128,
		direction: MediaDirection::Send,
	};
	let cipher = CipherSettings::new_random(
		&encryption,
		&KeyMaterialRefreshSettings::new(4, 2).unwrap(),
		&mut crate::rng::test_rng(),
	);
	let mut receiver = Decryption::new(Some(cipher.peer(&encryption)));
	let mut buffer = SendBuffer::new(&new_settings(), Some(cipher));
	let ts = Instant::ZERO;
	let payload = Bytes::from_static(b"rotate while retained");
	for n in 0..12 {
		buffer
			.push_data(DataPacket {
				payload: payload.clone(),
				..test_data_packet(n, false)
			})
			.unwrap();
	}
	let mut first = None;
	let mut announced = Vec::new();
	let mut last = None;
	for n in 0..12 {
		if n == 10 {
			let losses = [SeqNumber(0)].iter().collect();
			assert_eq!(buffer.add_to_loss_list(losses).count(), 1);
			let mut retry = buffer.take(ts).unwrap();
			assert_eq!(Some(&retry.payload), first.as_ref());
			receiver.decrypt(&mut retry).unwrap();
			assert_eq!(retry.payload, payload);
			buffer
				.update_largest_acked_seq_number(SeqNumber(10), None, None)
				.unwrap();
		}
		let (mut packet, km) = match buffer.transmit(ts, None, u64::MAX, usize::MAX) {
			Action::Announce(km) => (buffer.take(ts).unwrap(), Some(km)),
			Action::Data(packet) => (packet.clone(), None),
			other => panic!("{other:?}"),
		};
		if n == 0 {
			first = Some(packet.payload.clone());
		}
		assert_eq!(km.is_some(), n == 2 || n == 10);
		if let Some(km) = km {
			announced.push(km.clone());
			let echo = receiver.refresh_key_material(km).unwrap();
			buffer.encryption.handle_key_refresh_response(echo).unwrap();
		}
		assert_eq!(
			packet.encryption,
			if (4..=10).contains(&n) {
				DataEncryption::Odd
			} else {
				DataEncryption::Even
			}
		);
		last = Some(packet.clone());
		receiver.decrypt(&mut packet).unwrap();
		assert_eq!(packet.payload, payload);
	}

	// A late copy of the first refresh is acknowledged, but keeps the newer keys.
	let km = announced.swap_remove(0);
	assert_eq!(receiver.refresh_key_material(km.clone()), Ok(km));
	let mut last = last.unwrap();
	receiver.decrypt(&mut last).unwrap();
	assert_eq!(last.payload, payload);
}

#[test]
fn eviction_removes_retransmissions_and_bytes() {
	let settings = ConnectionSettings {
		send_buffer_size: PacketCount(1),
		..new_settings()
	};
	let mut buffer = SendBuffer::new(&settings, None);
	let first = test_data_packet(0, false);
	let next = test_data_packet(1, false);
	buffer.push_data(first).unwrap();
	buffer.take(Instant::ZERO).unwrap();
	assert!(buffer.push_data(next.clone()).is_err());
	assert_eq!(buffer.len_bytes(), next.wire_size());
	buffer.take(Instant::ZERO).unwrap();
	assert_eq!(buffer.take(at(TSBPD)).unwrap().seq_number, next.seq_number);
	assert!(buffer.drop_too_late_packets(at(2 * TSBPD)).is_some());
	assert!(buffer.next_rto().is_none());
	assert_eq!(buffer.len_bytes(), 0);
}

/// Only the oldest unacknowledged packet and the last one sent time out: the peer names any it
/// misses between them once the last arrives, and may hold the rest behind the gap.
#[test]
fn rto_retransmit() {
	let start = Instant::ZERO;
	let mut buffer = SendBuffer::new(&new_settings(), None);

	for n in 0..=3 {
		let _ = buffer.push_data(test_data_packet(n, false));
	}

	assert_eq!(buffer.drain(start).len(), 4);
	assert_eq!(buffer.take(start), None);
	let now = at(Duration::from_secs(1));
	buffer.peer_received();
	assert_eq!(
		buffer.drain(now),
		[test_data_packet(0, true), test_data_packet(3, true)]
	);

	// The first arrives, leaving the next as the oldest, already overdue.
	buffer
		.update_largest_acked_seq_number(SeqNumber(1), None, None)
		.unwrap();
	assert_eq!(buffer.drain(now), [test_data_packet(1, true)]);
}

/// A report that left before a retransmission could have arrived resends nothing, while one from
/// a round trip later does.
#[test]
fn a_repeated_nak_spares_the_repair_in_flight() {
	let mut buffer = SendBuffer::new(&new_settings(), None);
	buffer.rtt = Rtt::new(TimeSpan::from_millis(50), TimeSpan::from_millis(2)).unwrap();
	for n in 0..3 {
		buffer.push_data(test_data_packet(n, false)).unwrap();
	}
	assert_eq!(buffer.drain(Instant::ZERO).len(), 3);
	let nak = |buffer: &mut SendBuffer, ms: u32| {
		buffer.add_to_loss_list([SeqNumber(1)].iter().collect()).count();
		let packet = buffer.take(at(ms * MILLIS));
		assert!(buffer.lost_list.is_empty());
		packet
	};
	assert_eq!(nak(&mut buffer, 10), Some(test_data_packet(1, true)));
	assert_eq!(nak(&mut buffer, 35), None);
	// 50 - 4 × 2 ms after the retransmission.
	assert_eq!(nak(&mut buffer, 51), None);
	assert_eq!(nak(&mut buffer, 52), Some(test_data_packet(1, true)));
}

/// A packet sent on the handshake's 100 ms RTT guess is resent on the RTT the peer reports
/// after: held to the guess, the timeout that covers a lost NAK waits 100 + 4 × 50 + 20 =
/// 320 ms, past a 200 ms latency.
#[test]
fn retransmission_follows_the_rtt_learned_since_sending() {
	let settings = ConnectionSettings {
		rtt: 100 * MILLIS,
		..new_settings()
	};
	let mut buffer = SendBuffer::new(&settings, None);
	for n in 0..2 {
		buffer.push_data(test_data_packet(n, false)).unwrap();
	}
	assert_eq!(buffer.drain(Instant::ZERO).len(), 2);
	assert_eq!(buffer.next_deadline(Instant::ZERO), Some(at(320 * MILLIS)));

	// The peer acknowledges the first and measures a 1 ms round trip.
	let rtt = Rtt::new(TimeSpan::from_micros(1_000), TimeSpan::from_micros(500)).unwrap();
	let full_ack = FullAckSeqNumber::new(1);
	assert_eq!(
		buffer.update_largest_acked_seq_number(SeqNumber(1), full_ack, Some(rtt)),
		Ok(())
	);
	// 1 + 4 × 0.5 + 2 × 10 ms.
	let rto = at(23 * MILLIS);
	assert_eq!(buffer.next_deadline(Instant::ZERO), Some(rto));
	assert_eq!(buffer.drain(rto), vec![test_data_packet(1, true)]);
}

/// A higher RTT the peer reports after a packet was sent never postpones its retransmission:
/// libsrt's first full ACK carries its unmeasured 100 ms guess, which would push a 23 ms retry
/// on a measured 1 ms link to 320 ms, past a 200 ms latency if the packet's only NAK was lost.
#[test]
fn retransmission_keeps_the_deadline_it_was_armed_with() {
	let settings = ConnectionSettings {
		rtt: MILLIS,
		..new_settings()
	};
	let mut buffer = SendBuffer::new(&settings, None);
	for n in 0..2 {
		buffer.push_data(test_data_packet(n, false)).unwrap();
	}
	assert_eq!(buffer.drain(Instant::ZERO).len(), 2);
	// 1 + 4 × 0.5 + 2 × 10 ms.
	let rto = at(23 * MILLIS);
	assert_eq!(buffer.next_deadline(Instant::ZERO), Some(rto));

	// The peer acknowledges the first with its unmeasured guess.
	let guess = Rtt::new(TimeSpan::from_micros(100_000), TimeSpan::from_micros(50_000)).unwrap();
	let full_ack = FullAckSeqNumber::new(1);
	assert_eq!(
		buffer.update_largest_acked_seq_number(SeqNumber(1), full_ack, Some(guess)),
		Ok(())
	);
	assert_eq!(buffer.next_deadline(Instant::ZERO), Some(rto));
	assert_eq!(buffer.drain(rto), vec![test_data_packet(1, true)]);
	buffer.assert_bounded();
}

/// Only packets dropped since the peer's last ACK count as dropped, wherever that ACK falls and
/// whether or not anything is left in the buffer.
#[test]
fn only_unacknowledged_packets_count_as_dropped() {
	use Loss::*;
	let everything = || CompressedLossList::from(SeqNumber(SeqNumber::MAX - 5)..SeqNumber(8));
	let start = SeqNumber(SeqNumber::MAX - 5);
	let mut buffer = SendBuffer::new(&new_settings(), None);
	let losses = |buffer: &mut SendBuffer| buffer.add_to_loss_list(everything()).collect::<Vec<_>>();
	// Nothing was sent, so nothing was dropped.
	assert_eq!(losses(&mut buffer), [(Ignored, start..SeqNumber(8))]);

	for n in 0..6 {
		buffer.push_data(test_data_packet(n, false)).unwrap();
	}
	buffer.drain(Instant::ZERO);
	for _ in 0..4 {
		buffer.pop_front();
	}
	assert_eq!(
		losses(&mut buffer),
		[
			(Ignored, start..SeqNumber(0)),
			(Dropped, SeqNumber(0)..SeqNumber(4)),
			(Added, SeqNumber(4)..SeqNumber(6)),
			(Ignored, SeqNumber(6)..SeqNumber(8)),
		]
	);

	// This ACK is short of the front, so it is refused, but the peer is past packets 0 and 1.
	assert!(
		buffer
			.update_largest_acked_seq_number(SeqNumber(2), None, None)
			.is_err()
	);
	// An older one changes nothing.
	assert!(
		buffer
			.update_largest_acked_seq_number(SeqNumber(1), None, None)
			.is_err()
	);
	// Nor does one for packets never sent.
	assert!(
		buffer
			.update_largest_acked_seq_number(SeqNumber(7), None, None)
			.is_err()
	);
	assert_eq!(losses(&mut buffer)[1], (Dropped, SeqNumber(2)..SeqNumber(4)));

	buffer.pop_front();
	buffer.pop_front();
	assert_eq!(
		losses(&mut buffer)[1],
		(Dropped, SeqNumber(2)..SeqNumber(6)),
		"buffer empty"
	);
	let _ = buffer.update_largest_acked_seq_number(SeqNumber(6), None, None);
	assert_eq!(losses(&mut buffer), [(Ignored, start..SeqNumber(8))]);
	buffer.assert_bounded();
}

#[test]
fn loss_ranges_spanning_half_the_space() {
	use Loss::*;
	let mut buffer = SendBuffer::new(&new_settings(), None);
	for n in 0..=4 {
		let _ = buffer.push_data(test_data_packet(n, false));
	}
	buffer.drain(Instant::ZERO);

	let half = SeqNumber::MAX_DIFF;
	// From inside the buffer to the edge of never sent.
	assert_eq!(
		buffer
			.add_to_loss_list(CompressedLossList::from(SeqNumber(2)..SeqNumber(2 + half)))
			.collect::<Vec<_>>(),
		vec![
			(Added, SeqNumber(2)..SeqNumber(5)),
			(Ignored, SeqNumber(5)..SeqNumber(2 + half))
		]
	);
	assert_eq!(buffer.lost_list.iter().copied().collect::<Vec<_>>(), [2, 3, 4]);
	buffer.lost_list.clear();

	// Its start compares after the buffer's front and its end before the next to send, yet
	// it never touches the buffer.
	let start = SeqNumber(half / 2);
	assert_eq!(
		buffer
			.add_to_loss_list(CompressedLossList::from(start..start + half))
			.collect::<Vec<_>>(),
		vec![
			(Ignored, SeqNumber(half + 5)..start + half),
			(Ignored, start..SeqNumber(half + 5))
		]
	);
	assert!(buffer.lost_list.is_empty());
}

/// On close, an unacknowledged last packet whose retransmission timeout would miss the
/// drain deadline is resent once, early, even through a full flow window, and stays buffered.
#[test]
fn closing_retries_the_tail_once() {
	let mut buffer = SendBuffer::new(&new_settings(), None);
	for n in 0..2 {
		assert_eq!(buffer.push_data(test_data_packet(n, false)), Ok(()));
	}
	assert_eq!(buffer.drain(Instant::ZERO).len(), 2);
	// The tail fills the window the peer granted.
	buffer.apply_credit(SeqNumber(0), 1);
	assert_eq!(buffer.burst(), 0);

	// Its timeout falls before a generous deadline, so the normal path retries it.
	let generous = Some(at(Duration::from_millis(500)));
	assert!(!buffer.has_packets_to_send(Instant::ZERO, generous));

	let tight = Some(at(Duration::from_millis(10)));
	assert!(buffer.has_packets_to_send(Instant::ZERO, tight));
	assert_eq!(
		buffer.transmit(Instant::ZERO, tight, u64::MAX, usize::MAX),
		Action::Data(&test_data_packet(1, true))
	);
	assert_eq!(buffer.len(), 2);
	assert!(!buffer.has_packets_to_send(Instant::ZERO, tight), "once");
}

/// An ACK's advertised space bounds new sends, never below one packet nor above the
/// handshake's window.
#[test]
fn ack_credit_bounds_the_flow_window() {
	let mut buffer = SendBuffer::new(&new_settings(), None);
	for n in 0..4 {
		assert_eq!(buffer.push_data(test_data_packet(n, false)), Ok(()));
	}
	buffer.apply_credit(SeqNumber(0), 2);
	let sent = buffer.drain(Instant::ZERO).len();
	assert_eq!(sent, 2);
	assert!(!buffer.has_packets_to_send(Instant::ZERO, None));
	// A Lite ACK leaves one packet able to probe after the last outstanding ACK.
	buffer
		.update_largest_acked_seq_number(SeqNumber(2), None, None)
		.unwrap();
	assert!(buffer.has_packets_to_send(Instant::ZERO, None));
	assert_eq!(buffer.take(Instant::ZERO), Some(test_data_packet(2, false)));
	assert!(!buffer.has_packets_to_send(Instant::ZERO, None));
	buffer
		.update_largest_acked_seq_number(SeqNumber(3), None, None)
		.unwrap();
	// No space still lets one packet probe for more.
	buffer.apply_credit(SeqNumber(3), 0);
	assert!(buffer.has_packets_to_send(Instant::ZERO, None));
	buffer.apply_credit(SeqNumber(2), u32::MAX);
	assert_eq!(buffer.credit_limit, Some(SeqNumber(2) + SeqNumber::MAX_DIFF));
}

#[test]
fn ack_credit_survives_evicting_the_unsent_packet() {
	let mut buffer = SendBuffer::new(
		&ConnectionSettings {
			send_buffer_size: PacketCount(2),
			..new_settings()
		},
		None,
	);
	buffer.apply_credit(SeqNumber(0), 1);
	buffer.push_data(test_data_packet(0, false)).unwrap();
	buffer.push_data(test_data_packet(1, false)).unwrap();
	assert!(buffer.push_data(test_data_packet(2, false)).is_err());
	assert!(buffer.has_packets_to_send(Instant::ZERO, None));
	assert_eq!(buffer.take(Instant::ZERO), Some(test_data_packet(1, false)));
	assert!(!buffer.has_packets_to_send(Instant::ZERO, None));
}

/// Behind a full flow window, the oldest packet still drops once too late, and a peer's huge
/// RTT delays its retransmission no longer than the peer may stay idle.
#[test]
fn late_packets_drop_behind_a_full_window() {
	let settings = new_settings();
	let mut buffer = SendBuffer::new(&settings, None);
	// What a Full ACK at the wire's limit reports.
	let longest = TimeSpan::from_micros(i32::MAX);
	buffer.rtt = Rtt::new(longest, longest).unwrap();
	for n in 0..2 {
		buffer.push_data(test_data_packet(n, false)).unwrap();
	}
	assert_eq!(buffer.take(Instant::ZERO), Some(test_data_packet(0, false)));
	buffer.apply_credit(SeqNumber(0), 1);
	assert_eq!(buffer.burst(), 0);
	let rto = buffer.next_rto().map(|(rto, _)| rto);
	assert_eq!(rto, Some(at(settings.peer_idle_timeout)), "capped");

	// 125% of the 2 s latency, a microsecond past which packet 0 is too late.
	let expiry = at(TSBPD + TSBPD / 4 + Duration::from_micros(1));
	assert_eq!(buffer.next_deadline(Instant::ZERO), Some(expiry));
	assert!(!buffer.has_packets_to_send(at(TSBPD + TSBPD / 4), None));
	assert!(buffer.has_packets_to_send(expiry, None));
	assert_eq!(
		buffer.drop_too_late_packets(expiry),
		// Packet 1 shares packet 0's message.
		Some((SeqNumber(0)..SeqNumber(2), wire(2)))
	);
}

/// Only the first NAK repair can shorten its timer using the packet's
/// turnaround. A subsequent retransmission backs off on the original RTT.
#[test]
fn startup_retry_observes_the_feedback_delay() {
	for (feedback, timeout) in [(1, 33), (10, 60), (60, 210), (99, 327), (100, 330), (120, 330)] {
		let settings = ConnectionSettings {
			rtt: 100 * MILLIS,
			..new_settings()
		};
		let mut buffer = SendBuffer::new(&settings, None);
		buffer.push_data(test_data_packet(0, false)).unwrap();
		assert_eq!(buffer.drain(Instant::ZERO).len(), 1);
		assert_eq!(buffer.next_rto().unwrap().0, at(320 * MILLIS));
		buffer
			.update_largest_acked_seq_number(SeqNumber(0), FullAckSeqNumber::new(1), Some(Rtt::initial(settings.rtt)))
			.unwrap();
		assert_eq!(buffer.add_to_loss_list([SeqNumber(0)].iter().collect()).count(), 1);
		let now = at(feedback * MILLIS);
		buffer.peer_received();
		assert_eq!(buffer.drain(now).len(), 1);
		let due = at((feedback + timeout) * MILLIS);
		assert_eq!(buffer.next_rto().unwrap().0, due);
		assert!(buffer.take(at((feedback + timeout - 1) * MILLIS)).is_none());
		assert!(buffer.take(due).is_some());
		assert_eq!(buffer.next_rto().unwrap().0, at((feedback + timeout + 650) * MILLIS));
	}
}

#[test]
fn first_nak_repair_bounds_unmeasured_and_measured_rto() {
	// A fast NAK wins over both the 100 ms libsrt startup guess and a non-100 ms guess.
	for handshake in [1, 100] {
		let settings = ConnectionSettings {
			rtt: handshake * MILLIS,
			..new_settings()
		};
		let mut buffer = SendBuffer::new(&settings, None);
		buffer.push_data(test_data_packet(0, false)).unwrap();
		buffer.take(Instant::ZERO).unwrap();
		buffer
			.update_largest_acked_seq_number(SeqNumber(0), FullAckSeqNumber::new(1), Some(Rtt::initial(90 * MILLIS)))
			.unwrap();
		buffer.add_to_loss_list([SeqNumber(0)].iter().collect()).count();
		buffer.take(at(10 * MILLIS)).unwrap();
		assert_eq!(buffer.next_rto().unwrap().0, at(70 * MILLIS));
	}

	// A measured low-variance RTT remains the tighter bound than a slower NAK turnaround.
	let mut buffer = SendBuffer::new(&new_settings(), None);
	buffer.push_data(test_data_packet(0, false)).unwrap();
	buffer.take(Instant::ZERO).unwrap();
	let measured = Rtt::new(TimeSpan::from_micros(1_000), TimeSpan::from_micros(500)).unwrap();
	buffer
		.update_largest_acked_seq_number(SeqNumber(0), FullAckSeqNumber::new(1), Some(measured))
		.unwrap();
	buffer.add_to_loss_list([SeqNumber(0)].iter().collect()).count();
	buffer.take(at(100 * MILLIS)).unwrap();
	assert_eq!(buffer.next_rto().unwrap().0, at(133 * MILLIS));

	// Feedback above 100 ms is not clamped to the startup estimate.
	let settings = ConnectionSettings {
		rtt: 400 * MILLIS,
		..new_settings()
	};
	let mut buffer = SendBuffer::new(&settings, None);
	buffer.push_data(test_data_packet(0, false)).unwrap();
	buffer.take(Instant::ZERO).unwrap();
	let measured = Rtt::new(TimeSpan::from_millis(400), TimeSpan::from_millis(20)).unwrap();
	buffer
		.update_largest_acked_seq_number(SeqNumber(0), FullAckSeqNumber::new(1), Some(measured))
		.unwrap();
	buffer.add_to_loss_list([SeqNumber(0)].iter().collect()).count();
	buffer.take(at(400 * MILLIS)).unwrap();
	assert_eq!(buffer.next_rto().unwrap().0, at(910 * MILLIS));
}

#[test]
fn non_nak_and_later_repairs_keep_normal_backoff() {
	let settings = ConnectionSettings {
		rtt: 100 * MILLIS,
		..new_settings()
	};
	let mut buffer = SendBuffer::new(&settings, None);
	buffer.push_data(test_data_packet(0, false)).unwrap();
	buffer.take(Instant::ZERO).unwrap();
	// An RTO retransmission does not use the NAK turnaround shortcut.
	assert!(buffer.take(at(319 * MILLIS)).is_none());
	assert!(buffer.take(at(320 * MILLIS)).is_some());
	assert_eq!(buffer.next_rto().unwrap().0, at(650 * MILLIS));
	// A third transmission backs off normally even when it follows a NAK.
	buffer.add_to_loss_list([SeqNumber(0)].iter().collect()).count();
	buffer.peer_received();
	buffer.take(at(340 * MILLIS)).unwrap();
	assert_eq!(buffer.next_rto().unwrap().0, at(990 * MILLIS));
}

/// A repair can be interior to the flow window when credit runs out.
/// Neither a new NAK nor a smaller RTT should make that repair spin.
#[test]
fn budget_defers_repairs_without_consuming_a_send() {
	let mut buffer = SendBuffer::new(&new_settings(), None);
	for n in 0..4 {
		buffer
			.push_data(DataPacket {
				payload: Bytes::from_static(b"repair"),
				..test_data_packet(n, false)
			})
			.unwrap();
	}
	let now = Instant::ZERO;
	for n in 0..3 {
		assert_eq!(buffer.take(now).unwrap().seq_number, SeqNumber(n));
	}
	let nak = || [SeqNumber(1)].iter().collect();
	buffer.add_to_loss_list(nak()).count();
	let before = buffer.clone();
	// Even the budget decision belongs to the batch that can carry the packet.
	assert_eq!(buffer.transmit(now, None, 0, 21), Action::Leave);
	assert_eq!(buffer.transmit(now, None, 6, 21), Action::Leave);
	assert_eq!(buffer, before, "larger segment untouched");
	let Action::Data(data) = buffer.transmit(now, None, 5, 22) else {
		panic!("new data blocked")
	};
	assert_eq!(data.seq_number, SeqNumber(3));
	assert!(!data.retransmitted);
	let rto = at(20 * MILLIS);
	for ms in 0..20 {
		buffer.add_to_loss_list(nak()).count();
		let now = at(ms * MILLIS);
		assert!(!buffer.has_packets_to_send(now, None));
		assert_eq!(buffer.next_deadline(now), Some(rto));
		assert_eq!(buffer.transmit(now, None, u64::MAX, 22), Action::Idle);
		assert_eq!(buffer.buffer[1].sent, before.buffer[1].sent);
		assert_eq!(buffer.buffer[1].transmit_count, 1);
	}
	buffer.peer_received();
	assert_eq!(buffer.transmit(rto, None, 0, 22), Action::Idle);
	assert_eq!(buffer.next_deadline(rto), Some(at(40 * MILLIS)));
	// The first, the NAKed interior packet and the tail. Packet 2
	// is outstanding but the peer never reported it missing.
	assert_eq!(buffer.deferred.len(), 3);
	let later = at(40 * MILLIS);
	let sent = buffer.drain(later);
	assert_eq!(sent.iter().map(|p| p.seq_number.0).collect::<Vec<_>>(), [0, 1, 3]);
	assert!(sent.iter().all(|packet| packet.retransmitted));
	assert_eq!(
		buffer
			.buffer
			.iter()
			.map(|entry| entry.transmit_count)
			.collect::<Vec<_>>(),
		[2, 2, 1, 2]
	);
	assert!(buffer.deferred.is_empty());
}

#[test]
fn feedback_resumes_timed_repairs_after_silence() {
	let mut buffer = SendBuffer::new(&new_settings(), None);
	for n in 0..3 {
		buffer.push_data(test_data_packet(n, false)).unwrap();
	}
	assert_eq!(buffer.drain(Instant::ZERO).len(), 3);
	let now = at(100 * MILLIS);
	assert_eq!(buffer.drain(now), [test_data_packet(0, true)]);
	buffer.pop_front();
	assert_eq!(buffer.next_deadline(now), Some(now.saturating_add(KEEPALIVE)));
	buffer.peer_received();
	assert_eq!(
		buffer.drain(now),
		[test_data_packet(1, true), test_data_packet(2, true)]
	);
}

#[test]
fn quiet_before_sending_is_not_unanswered_media() {
	let mut buffer = SendBuffer::new(&new_settings(), None);
	let start = at(500 * MILLIS);
	for n in 0..2 {
		buffer.push_data(test_data_packet(n, false)).unwrap();
	}
	assert_eq!(buffer.drain(start).len(), 2);
	let due = start.saturating_add(buffer.retransmission_timeout(1));
	assert_eq!(
		buffer.drain(due),
		[test_data_packet(0, true), test_data_packet(1, true)]
	);
}
