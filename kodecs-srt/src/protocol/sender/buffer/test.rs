use super::*;

use std::time::Duration;

use crate::Instant;

use bytes::Bytes;

use crate::{
	options::{PacketCount, PacketSize},
	protocol::time::TimeBase,
};

/// Silence after which unanswered repairs slow down to this pace.
const KEEPALIVE: Duration = Duration::from_secs(1);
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
fn wire(count: u64) -> u64 {
	count * test_data_packet(0, false).wire_size() as u64
}

impl SendBuffer {
	/// Buffers a packet that there is room for.
	fn queue(&mut self, packet: DataPacket) {
		assert_eq!(self.push_data(packet), None);
	}

	fn take(&mut self, now: Instant) -> Option<DataPacket> {
		match self.transmit(now, None, usize::MAX) {
			Action::Data(packet, keys) => Some(keys.wire_packet(packet)),
			Action::Idle => None,
			action => panic!("expected media or idle, got {action:?}"),
		}
	}

	fn drain(&mut self, now: Instant) -> Vec<DataPacket> {
		std::iter::from_fn(|| self.take(now)).collect()
	}

	fn burst(&self) -> usize {
		self.window.burst()
	}

	fn has_packets_to_send(&self, now: Instant, closing: Option<Instant>) -> bool {
		self.window.is_busy(now.nanos(), closing.map(Instant::nanos))
	}

	fn next_deadline(&self, now: Instant) -> Option<Instant> {
		self.window.next_deadline(now.nanos()).map(Instant::from_nanos)
	}

	/// The earliest retransmission deadline.
	fn next_rto(&self) -> Option<Instant> {
		self.window.next_timeout().map(|(at, _)| Instant::from_nanos(at))
	}

	/// An ACK of nothing new that reports the RTT.
	fn report_rtt(&mut self, rtt: Rtt) {
		self.update_largest_acked_seq_number(SeqNumber(0), None, Some(rtt))
			.unwrap();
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
		buffer.queue(DataPacket {
			payload: payload.clone(),
			..test_data_packet(n, false)
		});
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
		let (mut packet, km) = match buffer.transmit(ts, None, usize::MAX) {
			Action::Announce(km) => (buffer.take(ts).unwrap(), Some(km)),
			Action::Data(packet, keys) => (keys.wire_packet(packet), None),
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
	buffer.queue(first);
	buffer.take(Instant::ZERO).unwrap();
	assert!(buffer.push_data(next.clone()).is_some());
	assert_eq!(buffer.len_bytes(), next.wire_size() as u64);
	assert_eq!(buffer.clone(), buffer);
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
	for n in 0..3 {
		buffer.queue(test_data_packet(n, false));
	}
	buffer.report_rtt(Rtt::new(TimeSpan::from_millis(50), TimeSpan::from_millis(2)).unwrap());
	assert_eq!(buffer.drain(Instant::ZERO).len(), 3);
	let nak = |buffer: &mut SendBuffer, ms: u32| {
		buffer.add_to_loss_list([SeqNumber(1)].iter().collect()).count();
		let packet = buffer.take(at(ms * MILLIS));
		assert_eq!(buffer.window.losses(), 0);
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
		buffer.queue(test_data_packet(n, false));
	}
	assert_eq!(buffer.drain(Instant::ZERO).len(), 2);
	assert_eq!(buffer.next_deadline(Instant::ZERO), Some(at(320 * MILLIS)));

	// The peer acknowledges the first and measures a 1 ms round trip.
	let rtt = Rtt::new(TimeSpan::from_micros(1_000), TimeSpan::from_micros(500)).unwrap();
	let full_ack = Some(FullAckSeqNumber(1));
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
		buffer.queue(test_data_packet(n, false));
	}
	assert_eq!(buffer.drain(Instant::ZERO).len(), 2);
	// 1 + 4 × 0.5 + 2 × 10 ms.
	let rto = at(23 * MILLIS);
	assert_eq!(buffer.next_deadline(Instant::ZERO), Some(rto));

	// The peer acknowledges the first with its unmeasured guess.
	let guess = Rtt::new(TimeSpan::from_micros(100_000), TimeSpan::from_micros(50_000)).unwrap();
	let full_ack = Some(FullAckSeqNumber(1));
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
		buffer.queue(test_data_packet(n, false));
	}
	buffer.drain(Instant::ZERO);
	// Too late for all but the last message.
	let late = at(TSBPD + TSBPD / 4 + 3 * MILLIS + MILLIS / 2);
	assert_eq!(
		buffer.drop_too_late_packets(late),
		Some((SeqNumber(0)..SeqNumber(4), wire(4)))
	);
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

	assert_eq!(
		buffer.drop_too_late_packets(at(2 * TSBPD)),
		Some((SeqNumber(4)..SeqNumber(6), wire(2)))
	);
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
	assert_eq!(buffer.window.losses(), 3);
	let repairs = [2, 3, 4].map(|n| test_data_packet(n, true));
	assert_eq!(buffer.drain(Instant::ZERO), repairs);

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
	assert_eq!(buffer.window.losses(), 0);
}

/// On close, an unacknowledged last packet whose retransmission timeout would miss the
/// drain deadline is resent once, early, even through a full flow window, and stays buffered.
#[test]
fn closing_retries_the_tail_once() {
	let mut buffer = SendBuffer::new(&new_settings(), None);
	for n in 0..2 {
		buffer.queue(test_data_packet(n, false));
	}
	assert_eq!(buffer.drain(Instant::ZERO).len(), 2);
	// The tail fills the window the peer granted.
	buffer.apply_credit(1);
	assert_eq!(buffer.burst(), 0);

	// Its timeout falls before a generous deadline, so the normal path retries it.
	let generous = Some(at(Duration::from_millis(500)));
	assert!(!buffer.has_packets_to_send(Instant::ZERO, generous));

	let tight = Some(at(Duration::from_millis(10)));
	assert!(buffer.has_packets_to_send(Instant::ZERO, tight));
	assert_eq!(
		buffer.transmit(Instant::ZERO, tight, usize::MAX),
		Action::Data(&test_data_packet(1, true), &Encryption::new(None))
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
		buffer.queue(test_data_packet(n, false));
	}
	buffer.apply_credit(2);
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
	buffer.apply_credit(0);
	assert!(buffer.has_packets_to_send(Instant::ZERO, None));
	buffer.apply_credit(u32::MAX);
	assert_eq!(buffer.burst(), 1, "all that waits");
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
	buffer.apply_credit(1);
	buffer.queue(test_data_packet(0, false));
	buffer.queue(test_data_packet(1, false));
	assert!(buffer.push_data(test_data_packet(2, false)).is_some());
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
	for n in 0..2 {
		buffer.queue(test_data_packet(n, false));
	}
	buffer.report_rtt(Rtt::new(longest, longest).unwrap());
	assert_eq!(buffer.take(Instant::ZERO), Some(test_data_packet(0, false)));
	buffer.apply_credit(1);
	assert_eq!(buffer.burst(), 0);
	assert_eq!(buffer.next_rto(), Some(at(settings.peer_idle_timeout)), "capped");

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
		buffer.queue(test_data_packet(0, false));
		assert_eq!(buffer.drain(Instant::ZERO).len(), 1);
		assert_eq!(buffer.next_rto().unwrap(), at(320 * MILLIS));
		buffer
			.update_largest_acked_seq_number(
				SeqNumber(0),
				Some(FullAckSeqNumber(1)),
				Some(Rtt::initial(settings.rtt)),
			)
			.unwrap();
		assert_eq!(buffer.add_to_loss_list([SeqNumber(0)].iter().collect()).count(), 1);
		let now = at(feedback * MILLIS);
		buffer.peer_received();
		assert_eq!(buffer.drain(now).len(), 1);
		let due = at((feedback + timeout) * MILLIS);
		assert_eq!(buffer.next_rto().unwrap(), due);
		assert!(buffer.take(at((feedback + timeout - 1) * MILLIS)).is_none());
		assert!(buffer.take(due).is_some());
		assert_eq!(buffer.next_rto().unwrap(), at((feedback + timeout + 650) * MILLIS));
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
		buffer.queue(test_data_packet(0, false));
		buffer.take(Instant::ZERO).unwrap();
		buffer
			.update_largest_acked_seq_number(SeqNumber(0), Some(FullAckSeqNumber(1)), Some(Rtt::initial(90 * MILLIS)))
			.unwrap();
		buffer.add_to_loss_list([SeqNumber(0)].iter().collect()).count();
		buffer.take(at(10 * MILLIS)).unwrap();
		assert_eq!(buffer.next_rto().unwrap(), at(70 * MILLIS));
	}

	// A measured low-variance RTT remains the tighter bound than a slower NAK turnaround.
	let mut buffer = SendBuffer::new(&new_settings(), None);
	buffer.queue(test_data_packet(0, false));
	buffer.take(Instant::ZERO).unwrap();
	let measured = Rtt::new(TimeSpan::from_micros(1_000), TimeSpan::from_micros(500)).unwrap();
	buffer
		.update_largest_acked_seq_number(SeqNumber(0), Some(FullAckSeqNumber(1)), Some(measured))
		.unwrap();
	buffer.add_to_loss_list([SeqNumber(0)].iter().collect()).count();
	buffer.take(at(100 * MILLIS)).unwrap();
	assert_eq!(buffer.next_rto().unwrap(), at(133 * MILLIS));

	// Feedback above 100 ms is not clamped to the startup estimate.
	let settings = ConnectionSettings {
		rtt: 400 * MILLIS,
		..new_settings()
	};
	let mut buffer = SendBuffer::new(&settings, None);
	buffer.queue(test_data_packet(0, false));
	buffer.take(Instant::ZERO).unwrap();
	let measured = Rtt::new(TimeSpan::from_millis(400), TimeSpan::from_millis(20)).unwrap();
	buffer
		.update_largest_acked_seq_number(SeqNumber(0), Some(FullAckSeqNumber(1)), Some(measured))
		.unwrap();
	buffer.add_to_loss_list([SeqNumber(0)].iter().collect()).count();
	buffer.take(at(400 * MILLIS)).unwrap();
	assert_eq!(buffer.next_rto().unwrap(), at(910 * MILLIS));
}

#[test]
fn non_nak_and_later_repairs_keep_normal_backoff() {
	let settings = ConnectionSettings {
		rtt: 100 * MILLIS,
		..new_settings()
	};
	let mut buffer = SendBuffer::new(&settings, None);
	buffer.queue(test_data_packet(0, false));
	buffer.take(Instant::ZERO).unwrap();
	// An RTO retransmission does not use the NAK turnaround shortcut.
	assert!(buffer.take(at(319 * MILLIS)).is_none());
	assert!(buffer.take(at(320 * MILLIS)).is_some());
	assert_eq!(buffer.next_rto().unwrap(), at(650 * MILLIS));
	// A third transmission backs off normally even when it follows a NAK.
	buffer.add_to_loss_list([SeqNumber(0)].iter().collect()).count();
	buffer.peer_received();
	buffer.take(at(340 * MILLIS)).unwrap();
	assert_eq!(buffer.next_rto().unwrap(), at(990 * MILLIS));
}

/// A NAK can name an interior packet with no timeout of its own.
#[test]
fn a_small_budget_preserves_repairs_and_allows_new_media() {
	let mut buffer = SendBuffer::new(&new_settings(), None);
	for n in 0..4 {
		buffer.queue(DataPacket {
			payload: Bytes::from_static(b"repair"),
			..test_data_packet(n, false)
		});
	}
	let now = Instant::ZERO;
	for n in 0..3 {
		assert_eq!(buffer.take(now).unwrap().seq_number, SeqNumber(n));
	}
	buffer.add_to_loss_list([SeqNumber(1)].iter().collect()).count();
	for budget in [0, 5, 6] {
		buffer.set_repair_budget(budget);
		let before = buffer.clone();
		assert_eq!(buffer.transmit(now, None, 21), Action::Leave);
		assert_eq!(buffer, before, "larger segment untouched");
	}
	buffer.set_repair_budget(5);
	let fresh = buffer.take(now).unwrap();
	assert_eq!(fresh.seq_number, SeqNumber(3));
	assert!(!fresh.retransmitted);
	assert_eq!(buffer.take(now), None);
	assert!(!buffer.has_packets_to_send(now, None));
	assert_eq!(buffer.next_deadline(now), Some(at(20 * MILLIS)));

	// Both the pending NAK and a new one can be honored before the RTO.
	buffer.add_to_loss_list([SeqNumber(2)].iter().collect()).count();
	buffer.set_repair_budget(12);
	let sent = buffer.drain(now);
	assert_eq!(sent.iter().map(|p| p.seq_number.0).collect::<Vec<_>>(), [1, 2]);
	assert!(sent.iter().all(|packet| packet.retransmitted));
	buffer.assert_bounded();
}

#[test]
fn a_saturated_timeout_can_only_fire_once() {
	let end = at(Duration::MAX);
	let mut buffer = SendBuffer::new(&new_settings(), None);
	buffer.queue(DataPacket {
		payload: Bytes::from_static(b"repair"),
		..test_data_packet(0, false)
	});
	assert!(!buffer.take(end.saturating_sub(MILLIS)).unwrap().retransmitted);
	buffer.set_repair_budget(0);
	assert_eq!(buffer.take(end), None);
	buffer.set_repair_budget(6);
	assert!(buffer.take(end).unwrap().retransmitted);
	buffer.set_repair_budget(6);
	assert_eq!(buffer.take(end), None);
}

#[test]
fn feedback_resumes_timed_repairs_after_silence() {
	let mut buffer = SendBuffer::new(&new_settings(), None);
	for n in 0..3 {
		buffer.queue(test_data_packet(n, false));
	}
	assert_eq!(buffer.drain(Instant::ZERO).len(), 3);
	let now = at(100 * MILLIS);
	assert_eq!(buffer.drain(now), [test_data_packet(0, true)]);
	buffer
		.update_largest_acked_seq_number(SeqNumber(1), None, None)
		.unwrap();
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
		buffer.queue(test_data_packet(n, false));
	}
	assert_eq!(buffer.drain(start).len(), 2);
	let due = buffer.next_rto().unwrap();
	assert_eq!(
		buffer.drain(due),
		[test_data_packet(0, true), test_data_packet(1, true)]
	);
}
