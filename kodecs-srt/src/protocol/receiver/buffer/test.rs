use super::*;
use crate::packet::TimeSpan;

impl ReceiveBuffer {
	fn next_message_release_time(&self) -> Option<Instant> {
		self.store.next_release().map(Instant::from_nanos)
	}

	fn prepare_loss_list(&mut self, now: Instant, rtt: TimeSpan, capacity: usize) -> Option<CompressedLossList> {
		let due = self.store.report(now.nanos(), rtt.as_duration().as_nanos(), capacity);
		let words = due
			.into_iter()
			.filter_map(|(first, end)| api::range(SeqNumber(first), SeqNumber(end)));
		let words: Vec<_> = words.flat_map(|list| list.0).collect();
		(!words.is_empty()).then_some(CompressedLossList(words))
	}

	fn rx_acknowledged_time(&self) -> Duration {
		Duration::from_micros(self.store.duration().into())
	}
}

use DataPacketAction::*;
use DataPacketError::*;

/// How much later than its playout an incomplete message is dropped.
const TOLERANCE: Duration = Duration::from_millis(5);

/// The packets that the allocated pages have room for, of which the store and the payloads have
/// as many.
fn slots(buf: &ReceiveBuffer) -> usize {
	assert_eq!(buf.store.pages(), buf.payloads.pages());
	buf.store.pages() * 64
}

fn basic_pack() -> DataPacket {
	DataPacket {
		seq_number: SeqNumber(1),
		message_loc: PacketLocation::ONLY,
		in_order_delivery: false,
		encryption: DataEncryption::None,
		retransmitted: false,
		message_number: MsgNumber(0),
		timestamp: TimeStamp::from_micros(0),
		dest_sockid: SocketId(4),
		payload: b"basic payload"[..].into(),
	}
}

/// Clearing on close moves past what it held, so a late copy of a packet it already
/// acknowledged is refused rather than delivered again.
#[test]
fn clear_refuses_what_it_held() {
	let start = Instant::ZERO;
	let mut buf = ReceiveBuffer::new(
		TimeBase::new(start),
		Duration::from_secs(2),
		true,
		SeqNumber(1),
		PacketCount(8192),
	);
	let packet = basic_pack();
	assert!(buf.push_packet(start, packet.clone()).is_ok());
	buf.clear();
	assert_eq!(buf.next_ack_dsn(), SeqNumber(2));
	assert!(matches!(buf.push_packet(start, packet), Err(PacketTooLate { .. })));
	buf.assert_bounded();
}

#[test]
fn not_ready_empty() {
	let tsbpd = Duration::from_secs(2);
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(3);

	let mut buf = ReceiveBuffer::new(TimeBase::new(start), tsbpd, true, init_seq_num, PacketCount(8192));

	assert_eq!(buf.next_ack_dsn(), init_seq_num);
	assert_eq!(buf.next_message_release_time(), None);
	assert_eq!(buf.pop_next_message(start), Ok(None));
}

#[test]
fn multi_packet_message_lost_last_packet() {
	let tsbpd = Duration::from_secs(2);
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(0);

	let mut buf = ReceiveBuffer::new(TimeBase::new(start), tsbpd, true, init_seq_num, PacketCount(8192));

	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num,
				message_loc: PacketLocation::FIRST,
				..basic_pack()
			}
		),
		Ok(Received {
			lrsn: init_seq_num + 1,
			recovered: false
		})
	);
	assert_eq!(buf.next_ack_dsn(), init_seq_num + 1);
	assert_eq!(
		buf.next_message_release_time(),
		Some(start.saturating_add(tsbpd + TOLERANCE))
	);
	assert_eq!(buf.pop_next_message(start.saturating_add(tsbpd)), Ok(None));

	// 1 lost packet
	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num + 2,
				message_loc: PacketLocation::FIRST,
				..basic_pack()
			}
		),
		Ok(ReceivedWithLoss([init_seq_num + 1].iter().collect()))
	);
	assert_eq!(buf.next_ack_dsn(), init_seq_num + 1);
	assert_eq!(
		buf.next_message_release_time(),
		Some(start.saturating_add(tsbpd + TOLERANCE))
	);
	assert_eq!(
		buf.pop_next_message(start.saturating_add(tsbpd * 2)),
		Err(MessageError {
			too_late_packets: SeqNumber(0)..SeqNumber(3),
			delay: Duration::from_millis(2_000)
		})
	);
}

#[test]
fn multi_packet_message_incomplete_transmission() {
	let tsbpd = Duration::from_secs(2);
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(5);

	let mut buf = ReceiveBuffer::new(TimeBase::new(start), tsbpd, true, init_seq_num, PacketCount(8192));

	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num,
				message_loc: PacketLocation::FIRST,
				..basic_pack()
			}
		),
		Ok(Received {
			lrsn: init_seq_num + 1,
			recovered: false
		})
	);
	assert_eq!(buf.next_ack_dsn(), init_seq_num + 1);
	assert_eq!(
		buf.next_message_release_time(),
		Some(start.saturating_add(tsbpd + TOLERANCE))
	);
	assert_eq!(buf.pop_next_message(start.saturating_add(tsbpd)), Ok(None));
	assert_eq!(buf.pop_next_message(start.saturating_add(tsbpd)), Ok(None));

	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num + 1,
				message_loc: PacketLocation::empty(),
				..basic_pack()
			}
		),
		Ok(Received {
			lrsn: init_seq_num + 2,
			recovered: false
		})
	);
	assert_eq!(buf.next_ack_dsn(), init_seq_num + 2);
	assert_eq!(
		buf.next_message_release_time(),
		Some(start.saturating_add(tsbpd + TOLERANCE))
	);
	assert_eq!(buf.pop_next_message(start.saturating_add(tsbpd)), Ok(None));
}

#[test]
fn single_packet_message_ready() {
	let tsbpd = Duration::from_secs(2);
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(5);

	let mut buf = ReceiveBuffer::new(TimeBase::new(start), tsbpd, true, init_seq_num, PacketCount(8192));

	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num,
				message_loc: PacketLocation::FIRST | PacketLocation::LAST,
				payload: b"hello"[..].into(),
				..basic_pack()
			}
		),
		Ok(Received {
			lrsn: init_seq_num + 1,
			recovered: false
		})
	);
	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num + 1,
				message_loc: PacketLocation::empty(),
				payload: b"no"[..].into(),
				..basic_pack()
			}
		),
		Ok(Received {
			lrsn: init_seq_num + 2,
			recovered: false
		})
	);
	assert_eq!(buf.next_ack_dsn(), init_seq_num + 2);
	assert_eq!(buf.next_message_release_time(), Some(start.saturating_add(tsbpd)));
	assert_eq!(
		buf.pop_next_message(start.saturating_add(tsbpd * 2)),
		Ok(Some((start, b"hello"[..].into())))
	);
}

#[test]
fn push_packet_multi_packet_message_ready() {
	let tsbpd = Duration::from_secs(2);
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(5);

	let mut buf = ReceiveBuffer::new(TimeBase::new(start), tsbpd, true, init_seq_num, PacketCount(8192));
	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num,
				message_loc: PacketLocation::FIRST,
				payload: b"hello"[..].into(),
				..basic_pack()
			}
		),
		Ok(Received {
			lrsn: init_seq_num + 1,
			recovered: false
		})
	);
	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num + 1,
				message_loc: PacketLocation::empty(),
				payload: b"yas"[..].into(),
				..basic_pack()
			}
		),
		Ok(Received {
			lrsn: init_seq_num + 2,
			recovered: false
		})
	);
	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num + 2,
				message_loc: PacketLocation::LAST,
				payload: b"nas"[..].into(),
				..basic_pack()
			}
		),
		Ok(Received {
			lrsn: init_seq_num + 3,
			recovered: false
		})
	);
	assert_eq!(buf.next_ack_dsn(), init_seq_num + 3);
	assert_eq!(buf.next_message_release_time(), Some(start.saturating_add(tsbpd)));
	assert_eq!(buf.pop_next_message(start), Ok(None));
	assert_eq!(
		buf.pop_next_message(start.saturating_add(tsbpd * 2)),
		Ok(Some((start, b"helloyasnas"[..].into())))
	);

	assert!(buf.store.is_drained());
}

#[test]
fn prepare_loss_list() {
	let tsbpd = Duration::from_secs(2);
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(5);
	let mean_rtt = TimeSpan::from_micros(10_000);

	let mut buf = ReceiveBuffer::new(TimeBase::new(start), tsbpd, true, init_seq_num, PacketCount(8192));

	assert_eq!(buf.prepare_loss_list(start, mean_rtt, usize::MAX), None);

	let now = start;
	assert_eq!(
		buf.push_packet(
			now,
			DataPacket {
				seq_number: init_seq_num,
				message_loc: PacketLocation::FIRST,
				payload: b"hello"[..].into(),
				..basic_pack()
			}
		),
		Ok(Received {
			lrsn: init_seq_num + 1,
			recovered: false
		})
	);
	assert_eq!(
		buf.push_packet(
			now,
			DataPacket {
				seq_number: init_seq_num + 5,
				message_loc: PacketLocation::LAST,
				payload: b"yas"[..].into(),
				..basic_pack()
			},
		),
		Ok(ReceivedWithLoss((init_seq_num + 1..init_seq_num + 5).into()))
	);
	assert_eq!(buf.prepare_loss_list(now, mean_rtt, usize::MAX), None);

	assert_eq!(
		buf.push_packet(
			now,
			DataPacket {
				seq_number: init_seq_num + 15,
				message_loc: PacketLocation::LAST,
				payload: b"nas"[..].into(),
				..basic_pack()
			}
		),
		Ok(ReceivedWithLoss((init_seq_num + 6..init_seq_num + 15).into()))
	);
	assert_eq!(buf.prepare_loss_list(now, mean_rtt, usize::MAX), None);

	// Each round trip past a loss's last report reports it again, however often it was.
	let mut now = now;
	for _ in 0..10 {
		now = now + mean_rtt;
		assert_eq!(buf.prepare_loss_list(now, mean_rtt, usize::MAX), None);
		now = now + TimeSpan::from_micros(1);
		assert_eq!(
			buf.prepare_loss_list(now, mean_rtt, usize::MAX),
			Some((1..5).chain(6..15).map(|a| init_seq_num + a).collect())
		);
	}
}

#[test]
fn drop_too_late_packets() {
	// packets:
	//  (0) missing
	//  (1) late
	//  (0) missing
	//  (2) on time

	let tsbpd = Duration::from_secs(2);
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(0);

	let mut buf = ReceiveBuffer::new(TimeBase::new(start), tsbpd, true, init_seq_num, PacketCount(8192));

	let now = start;
	let _ = buf.push_packet(
		now,
		DataPacket {
			seq_number: init_seq_num + 1,
			message_loc: PacketLocation::FIRST,
			..basic_pack()
		},
	);
	assert_eq!(buf.pop_next_message(now), Ok(None));
	assert_eq!(buf.next_ack_dsn(), init_seq_num);

	let now = now.saturating_add(tsbpd);
	let _ = buf.push_packet(
		now,
		DataPacket {
			timestamp: TimeStamp::MIN + tsbpd,
			seq_number: init_seq_num + 3,
			payload: b"test"[..].into(),
			..basic_pack()
		},
	);
	assert_eq!(buf.pop_next_message(now), Ok(None));
	assert_eq!(buf.next_ack_dsn(), init_seq_num);

	// 5 ms buffer release tolerance, we are ok with releasing them 5ms late
	let now = now.saturating_add(Duration::from_millis(5));
	// it should drop all packets before and including the last late packet
	assert_eq!(
		buf.pop_next_message(now),
		Err(MessageError {
			too_late_packets: SeqNumber(0)..SeqNumber(2),
			delay: Duration::from_millis(5)
		})
	);
	assert_eq!(buf.next_ack_dsn(), SeqNumber(2));

	// it should continue to wait for any remaining missing packets
	assert_eq!(buf.pop_next_message(now), Ok(None));
	assert_eq!(buf.next_ack_dsn(), SeqNumber(2));
}

#[test]
fn not_dropping_too_late_packets() {
	let tsbpd = Duration::from_secs(2);
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(5);

	let mut buf = ReceiveBuffer::new(TimeBase::new(start), tsbpd, false, init_seq_num, PacketCount(8192));

	let now = start;
	let _ = buf.push_packet(
		now,
		DataPacket {
			seq_number: init_seq_num + 1,
			message_loc: PacketLocation::FIRST,
			payload: b"hello"[..].into(),
			..basic_pack()
		},
	);
	let _ = buf.push_packet(
		now,
		DataPacket {
			seq_number: init_seq_num + 2,
			message_loc: PacketLocation::MIDDLE,
			payload: b"hello"[..].into(),
			..basic_pack()
		},
	);
	assert_eq!(buf.pop_next_message(now), Ok(None));
	assert_eq!(buf.next_ack_dsn(), init_seq_num);

	let now = now.saturating_add(tsbpd);
	let _ = buf.push_packet(
		now,
		DataPacket {
			timestamp: TimeStamp::MIN + tsbpd,
			seq_number: init_seq_num + 5,
			message_loc: PacketLocation::ONLY,
			payload: b"yas"[..].into(),
			..basic_pack()
		},
	);
	assert_eq!(buf.pop_next_message(now), Ok(None));
	assert_eq!(buf.next_ack_dsn(), init_seq_num);

	// 2 ms buffer release tolerance, we are ok with releasing them 2ms late
	let now = now.saturating_add(Duration::from_millis(5));
	// it should not drop packets
	assert_eq!(buf.pop_next_message(now), Ok(None));
	assert_eq!(buf.next_ack_dsn(), init_seq_num, "{buf:?}");

	// 2 ms buffer release tolerance, we are ok with releasing them 2ms late
	let now = now.saturating_add(tsbpd).saturating_add(Duration::from_millis(5));
	// it should not drop packets
	assert_eq!(buf.pop_next_message(now), Ok(None));
	assert_eq!(buf.next_ack_dsn(), init_seq_num);

	assert_eq!(buf.pop_next_message(now), Ok(None));
	assert_eq!(buf.next_ack_dsn(), init_seq_num);
}

#[test]
fn drop_message() {
	let tsbpd = Duration::from_secs(2);
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(5);
	let mean_rtt = TimeSpan::from_micros(10_000);

	let mut buf = ReceiveBuffer::new(TimeBase::new(start), tsbpd, true, init_seq_num, PacketCount(8192));

	let now = start;
	assert_eq!(
		buf.push_packet(
			now,
			DataPacket {
				seq_number: init_seq_num + 3,
				message_loc: PacketLocation::LAST,
				payload: b"yas"[..].into(),
				..basic_pack()
			},
		),
		Ok(ReceivedWithLoss((init_seq_num..init_seq_num + 3).into()))
	);

	// fully out of bounds
	assert_eq!(buf.drop_packets(init_seq_num + 9..init_seq_num + 12), 0);

	// only drop packets that are marked Lost, i.e. pending NAK
	assert_eq!(buf.drop_packets(init_seq_num - 1..init_seq_num + 5), 3);

	// no longer schedule the dropped packets for NAK
	let now = now + mean_rtt * 3;
	assert_eq!(buf.prepare_loss_list(now, mean_rtt, usize::MAX), None);
}

#[test]
fn playout_latency_for_media_sent_before_origin() {
	let ms = Duration::from_millis;
	let start = Instant::ZERO;
	for first in [SeqNumber(1), SeqNumber(0)] {
		let peer_clock = TimeBase::at(start, TimeStamp::from_micros(20_000));
		let mut buf = ReceiveBuffer::new(peer_clock, ms(120), true, first, PacketCount(8));
		buf.push_packet(start, basic_pack()).unwrap();
		let release = start.saturating_add(ms(100));
		let deadline = if first == SeqNumber(1) {
			release
		} else {
			release.saturating_add(ms(5))
		};
		assert_eq!(buf.next_message_release_time(), Some(deadline));
		assert_eq!(buf.pop_next_message(deadline.saturating_sub(ms(1))), Ok(None));
		if first == SeqNumber(0) {
			assert_eq!(
				buf.pop_next_message(deadline).unwrap_err().delay,
				Duration::from_millis(5)
			);
		}
		assert_eq!(buf.pop_next_message(deadline), Ok(Some((start, basic_pack().payload))));
	}
}

#[test]
fn late_drop_preserves_complete_message_after_gap() {
	let start = Instant::ZERO;
	let mut buf = ReceiveBuffer::new(
		TimeBase::new(start),
		Duration::from_secs(1),
		true,
		SeqNumber(0),
		PacketCount(8),
	);
	buf.push_packet(start, basic_pack()).unwrap();
	let deadline = buf.next_message_release_time().unwrap();
	assert!(buf.pop_next_message(deadline).is_err());
	assert_eq!(buf.pop_next_message(deadline), Ok(Some((start, basic_pack().payload))));
}

#[test]
fn malformed_fragments_do_not_block_playout_without_late_drop() {
	use PacketLocation as Loc;
	let now = Instant::ZERO;
	for prefix in [
		&[(Loc::LAST, 1)][..],
		&[(Loc::FIRST, 1)],
		&[(Loc::FIRST, 2)], // A new FIRST breaks the message even if its number repeats.
		&[(Loc::FIRST, 1), (Loc::LAST, 2)],
	] {
		let mut buf = ReceiveBuffer::new(TimeBase::new(now), Duration::ZERO, false, SeqNumber(0), PacketCount(4));
		let packets = prefix.iter().chain(&[(Loc::ONLY, 2), (Loc::ONLY, 3)]);
		for (seq, &(message_loc, number)) in packets.enumerate() {
			let data = DataPacket {
				seq_number: SeqNumber(seq as u32),
				message_loc,
				message_number: MsgNumber(number),
				payload: Bytes::from(vec![seq as u8]),
				..basic_pack()
			};
			buf.push_packet(now, data).unwrap();
		}

		for seq in prefix.len()..prefix.len() + 2 {
			assert_eq!(
				buf.pop_next_message(now),
				Ok(Some((now, Bytes::from(vec![seq as u8])))),
				"{prefix:?}"
			);
		}
		assert_eq!(buf.store.drops(), prefix.len() as u64);
		assert!(buf.store.is_drained());
	}
}

#[test]
fn orphan_fragments_cannot_fill_the_window_without_late_drop() {
	let now = Instant::ZERO;
	let capacity = PacketCount(4);
	let mut buf = ReceiveBuffer::new(TimeBase::new(now), Duration::ZERO, false, SeqNumber(0), capacity);
	for n in 0..capacity.0 {
		buf.push_packet(
			now,
			DataPacket {
				seq_number: SeqNumber(n as u32),
				message_loc: PacketLocation::MIDDLE,
				..basic_pack()
			},
		)
		.unwrap();
	}
	let next = DataPacket {
		seq_number: SeqNumber(capacity.0 as u32),
		..basic_pack()
	};
	buf.push_packet(now, next).unwrap();
	assert_eq!(buf.store.drops(), capacity.0);
	assert_eq!(buf.pop_next_message(now), Ok(Some((now, basic_pack().payload))));
}

#[test]
fn a_gap_before_a_new_message_can_still_be_repaired() {
	use PacketLocation as Loc;
	let now = Instant::ZERO;
	let mut buf = ReceiveBuffer::new(TimeBase::new(now), Duration::ZERO, false, SeqNumber(0), PacketCount(3));
	let packet = |seq, message_loc| DataPacket {
		seq_number: SeqNumber(seq),
		message_loc,
		payload: Bytes::from(vec![seq as u8]),
		..basic_pack()
	};
	buf.push_packet(now, packet(0, Loc::FIRST)).unwrap();
	buf.push_packet(now, packet(2, Loc::ONLY)).unwrap();
	assert_eq!(buf.pop_next_message(now), Ok(None));

	buf.push_packet(now, packet(1, Loc::LAST)).unwrap();
	assert_eq!(buf.pop_next_message(now), Ok(Some((now, Bytes::from(vec![0, 1])))));
	assert_eq!(buf.pop_next_message(now), Ok(Some((now, Bytes::from(vec![2])))));
	assert_eq!(buf.store.drops(), 0);
}

#[test]
fn explicit_drop_releases_the_next_message_without_late_drop() {
	let start = Instant::ZERO;
	let mut buf = ReceiveBuffer::new(
		TimeBase::new(start),
		Duration::ZERO,
		false,
		SeqNumber(10),
		PacketCount(8),
	);
	buf.push_packet(
		start,
		DataPacket {
			seq_number: SeqNumber(11),
			..basic_pack()
		},
	)
	.unwrap();
	assert_eq!(buf.drop_packets(SeqNumber(10)..SeqNumber(11)), 1);
	assert_eq!(buf.next_ack_dsn(), SeqNumber(12));
	assert_eq!(buf.pop_next_message(start), Ok(Some((start, basic_pack().payload))));
}

#[test]
fn drop_packets_across_the_wrap() {
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(SeqNumber::MAX - 2);
	let mut buf = ReceiveBuffer::new(
		TimeBase::new(start),
		Duration::from_secs(2),
		true,
		init_seq_num,
		PacketCount(8192),
	);

	// Lose the two before the wrap and the two after it.
	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num + 4,
				message_loc: PacketLocation::LAST,
				payload: b"yas"[..].into(),
				..basic_pack()
			},
		),
		Ok(ReceivedWithLoss((init_seq_num..init_seq_num + 4).into()))
	);

	// A peer's backwards range drops nothing.
	assert_eq!(buf.drop_packets(init_seq_num + 3..init_seq_num + 1), 0);
	// One that crosses the wrap drops on both sides of it.
	assert_eq!(buf.drop_packets(init_seq_num + 1..init_seq_num + 3), 2);
	assert_eq!(buf.drop_packets(init_seq_num - 1..init_seq_num + 9), 2);
}

#[test]
fn buffer_sizing() {
	let tsbpd = Duration::from_secs(2);
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(5);

	let mut buf = ReceiveBuffer::new(TimeBase::new(start), tsbpd, true, init_seq_num, PacketCount(10));

	assert_eq!(buf.store.available(), 10);

	// in order, no overrun
	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num,
				..basic_pack()
			},
		),
		Ok(Received {
			lrsn: init_seq_num + 1,
			recovered: false
		})
	);
	assert_eq!(buf.store.available(), 9);

	// normal, no overrun
	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num + 8,
				..basic_pack()
			},
		),
		Ok(ReceivedWithLoss((init_seq_num + 1..init_seq_num + 8).into()))
	);
	assert_eq!(buf.store.available(), 1);

	// past end, overrun
	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num + 10,
				..basic_pack()
			},
		),
		Err(PacketTooEarly {
			seq_number: init_seq_num + 10,
			buffer_available: 1,
			buffer_required: 2
		})
	);
	assert_eq!(buf.store.available(), 1);

	// normal, no overrun
	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num + 9,
				..basic_pack()
			},
		),
		Ok(Received {
			lrsn: init_seq_num + 1,
			recovered: false
		})
	);
	assert_eq!(buf.store.available(), 0);

	// past end, overrun
	assert_eq!(
		buf.push_packet(
			start,
			DataPacket {
				seq_number: init_seq_num + 10,
				..basic_pack()
			},
		),
		Err(BufferFull {
			seq_number: init_seq_num + 10,
			buffer_size: 10
		})
	);
	assert_eq!(buf.store.available(), 0);

	// make room for last packetx
	buf.pop_next_message(start.saturating_add(tsbpd)).unwrap();
	assert_eq!(buf.store.available(), 1);

	// should work this time
	assert_eq!(
		buf.push_packet(
			start.saturating_add(tsbpd),
			DataPacket {
				seq_number: init_seq_num + 10,
				..basic_pack()
			},
		),
		Ok(Received {
			lrsn: init_seq_num + 1,
			recovered: false
		})
	);
	assert_eq!(buf.store.available(), 0);
}

#[test]
fn rx_acknowledged_time() {
	let tsbpd = Duration::from_secs(2);
	let start = Instant::ZERO;
	let init_seq_num = SeqNumber(5);

	let mut buf = ReceiveBuffer::new(TimeBase::new(start), tsbpd, true, init_seq_num, PacketCount(10));

	let add_packet = |i, buf: &mut ReceiveBuffer| {
		buf.push_packet(
			start.saturating_add(Duration::from_micros(u64::from(i) * 10)),
			DataPacket {
				seq_number: init_seq_num + i,
				timestamp: TimeStamp::from_micros(i * 10),
				..basic_pack()
			},
		)
		.unwrap();
	};

	assert_eq!(buf.rx_acknowledged_time(), Duration::from_secs(0));

	add_packet(0, &mut buf);
	assert_eq!(buf.rx_acknowledged_time(), Duration::from_secs(0));

	// in order, increases rx_acknowledged_time
	add_packet(1, &mut buf);
	assert_eq!(buf.rx_acknowledged_time(), Duration::from_micros(10));

	// out of order, no change
	add_packet(3, &mut buf);
	assert_eq!(buf.rx_acknowledged_time(), Duration::from_micros(10));

	// got missing paket, goes up
	add_packet(2, &mut buf);
	assert_eq!(buf.rx_acknowledged_time(), Duration::from_micros(30));

	// pop packets
	buf.pop_next_message(start.saturating_add(tsbpd).saturating_add(Duration::from_micros(10)))
		.unwrap()
		.unwrap();
	assert_eq!(buf.rx_acknowledged_time(), Duration::from_micros(20));

	buf.pop_next_message(start.saturating_add(tsbpd).saturating_add(Duration::from_micros(20)))
		.unwrap()
		.unwrap();
	assert_eq!(buf.rx_acknowledged_time(), Duration::from_micros(10));

	buf.pop_next_message(start.saturating_add(tsbpd).saturating_add(Duration::from_micros(30)))
		.unwrap()
		.unwrap();
	assert_eq!(buf.rx_acknowledged_time(), Duration::from_micros(0));

	buf.pop_next_message(start.saturating_add(tsbpd).saturating_add(Duration::from_micros(40)))
		.unwrap()
		.unwrap();
	assert_eq!(buf.rx_acknowledged_time(), Duration::from_micros(0));

	assert_eq!(
		buf.pop_next_message(start.saturating_add(tsbpd).saturating_add(Duration::from_micros(40)))
			.unwrap(),
		None
	);
	assert_eq!(buf.rx_acknowledged_time(), Duration::from_micros(0));
}

/// A NAK packs whole runs of losses until the next would overflow its capacity, and only the
/// losses it carries wait longer before they are reported again.
#[test]
fn a_nak_carries_whole_runs_within_its_capacity() {
	let start = Instant::ZERO;
	let mean_rtt = TimeSpan::from_millis(10);
	let mut buf = ReceiveBuffer::new(
		TimeBase::new(start),
		Duration::from_secs(2),
		true,
		SeqNumber(0),
		PacketCount(8192),
	);
	// Losses: 1, 3..=5, 7, 9..=10.
	for n in [0, 2, 6, 8, 11] {
		let _ = buf.push_packet(
			start,
			DataPacket {
				seq_number: SeqNumber(n),
				..basic_pack()
			},
		);
	}
	buf.assert_bounded();
	assert!(buf.store.has_loss());
	let losses = |list: &[u32]| Some(list.iter().copied().map(SeqNumber).collect());
	let now = start.saturating_add(Duration::from_secs(1));

	// 1 then 3..=5 fill three entries, and 7 would be a fourth.
	assert_eq!(buf.prepare_loss_list(now, mean_rtt, 3), losses(&[1, 3, 4, 5]));
	// 7 fits, but 9..=10 takes two entries, so it waits whole.
	assert_eq!(buf.prepare_loss_list(now, mean_rtt, 2), losses(&[7]));
	assert_eq!(buf.prepare_loss_list(now, mean_rtt, 2), losses(&[9, 10]));
	assert_eq!(buf.prepare_loss_list(now, mean_rtt, 2), None, "each waits an RTT again");
	let later = now.saturating_add(Duration::from_millis(11));
	assert_eq!(
		buf.prepare_loss_list(later, mean_rtt, usize::MAX),
		losses(&[1, 3, 4, 5, 7, 9, 10])
	);
}

/// An empty live receiver resumes at a packet past its capacity, counting the gap the sender
/// dropped without notice, while one without late drop or with packets buffered refuses it.
#[test]
fn an_empty_buffer_resynchronizes_past_its_capacity() {
	let start = Instant::ZERO;
	let at = |seq_number| DataPacket {
		seq_number,
		..basic_pack()
	};
	let mut buf = ReceiveBuffer::new(
		TimeBase::new(start),
		Duration::ZERO,
		true,
		SeqNumber(5),
		PacketCount(10),
	);
	assert_eq!(
		buf.push_packet(start, at(SeqNumber(25))),
		Ok(Received {
			lrsn: SeqNumber(26),
			recovered: false
		})
	);
	assert_eq!(buf.store.drops(), 20);
	buf.assert_bounded();
	assert_eq!(buf.pop_next_message(start).map(|m| m.is_some()), Ok(true));
	assert!(matches!(
		buf.push_packet(start, at(SeqNumber(24))),
		Err(PacketTooLate { .. })
	));

	// Packets still buffered mark the gap as the sender's to fill, not to skip.
	assert_eq!(
		buf.push_packet(start, at(SeqNumber(26))),
		Ok(Received {
			lrsn: SeqNumber(27),
			recovered: false
		})
	);
	assert!(matches!(
		buf.push_packet(start, at(SeqNumber(40))),
		Err(PacketTooEarly { .. })
	));

	let mut buf = ReceiveBuffer::new(
		TimeBase::new(start),
		Duration::ZERO,
		false,
		SeqNumber(5),
		PacketCount(10),
	);
	assert!(matches!(
		buf.push_packet(start, at(SeqNumber(25))),
		Err(PacketTooEarly { .. })
	));
	assert_eq!(buf.store.drops(), 0);
}

#[test]
fn resync_skips_partial_message_without_delaying_the_next() {
	let start = Instant::ZERO;
	for fragments in [
		&[PacketLocation::MIDDLE, PacketLocation::LAST][..],
		&[PacketLocation::LAST],
	] {
		let mut buf = ReceiveBuffer::new(
			TimeBase::new(start),
			Duration::ZERO,
			true,
			SeqNumber(5),
			PacketCount(10),
		);
		let mut seq_number = SeqNumber(25);
		for &message_loc in fragments {
			buf.push_packet(
				start,
				DataPacket {
					seq_number,
					message_loc,
					..basic_pack()
				},
			)
			.unwrap();
			seq_number += 1;
		}
		buf.push_packet(
			start,
			DataPacket {
				seq_number,
				message_number: MsgNumber(1),
				..basic_pack()
			},
		)
		.unwrap();

		assert_eq!(buf.next_message_release_time(), Some(start));
		assert_eq!(buf.pop_next_message(start), Ok(Some((start, basic_pack().payload))));
		assert_eq!(buf.store.drops(), 20 + fragments.len() as u64);
		buf.assert_bounded();
	}
}

/// The window a peer's sequence numbers span costs nothing until packets fill it.
#[test]
fn memory_follows_what_arrived() {
	let start = Instant::ZERO;
	let mut buf = ReceiveBuffer::new(
		TimeBase::new(start),
		Duration::from_secs(1),
		true,
		SeqNumber(0),
		PacketCount(8192),
	);
	assert_eq!(slots(&buf), 0);
	let far = DataPacket {
		seq_number: SeqNumber(8000),
		..basic_pack()
	};
	buf.push_packet(start, far).unwrap();
	assert_eq!(buf.store.available(), 8192 - 8001);
	assert_eq!(buf.store.losses(), 1);
	assert_eq!(slots(&buf), 64);
	assert_eq!(buf.drop_packets(SeqNumber(0)..SeqNumber(8000)), 8000);
	assert!(
		buf.pop_next_message(start.saturating_add(Duration::from_secs(1)))
			.unwrap()
			.is_some()
	);
	assert_eq!(slots(&buf), 0);
}

/// Fill a gap between fragment runs across a page and the sequence wrap. A full
/// second window then reuses the same slots, including both ends of a split page.
#[test]
fn reordered_fragments_join_across_wrap_and_reuse_pages() {
	let now = Instant::ZERO;
	let base = SeqNumber(SeqNumber::MAX - 63);
	let mut buf = ReceiveBuffer::new(TimeBase::new(now), Duration::ZERO, true, base, PacketCount(128));
	for round in 0..3 {
		let start = base + round * 128;
		for i in (0..128).rev().filter(|&i| i != 63).chain([63]) {
			let packet = DataPacket {
				seq_number: start + i,
				message_loc: match i {
					0 => PacketLocation::FIRST,
					127 => PacketLocation::LAST,
					_ => PacketLocation::MIDDLE,
				},
				payload: Bytes::from(vec![i as u8]),
				..basic_pack()
			};
			buf.push_packet(now, packet.clone()).unwrap();
			assert!(matches!(buf.push_packet(now, packet), Err(DiscardedDuplicate { .. })));
			buf.assert_bounded();
			if i != 63 {
				assert_eq!(buf.pop_next_message(now), Ok(None));
			}
		}
		assert_eq!(buf.next_message_release_time(), Some(now));
		assert_eq!(
			buf.pop_next_message(now),
			Ok(Some((now, Bytes::from((0..128).collect::<Vec<u8>>()))))
		);
		assert_eq!(slots(&buf), 0);
	}
}

/// Once nothing more can arrive, only what is still deliverable waits for its time.
#[test]
fn finishing_keeps_only_deliverable_messages() {
	use PacketLocation as Loc;
	let start = Instant::ZERO;
	let release = Duration::from_secs(1);
	let run = |late_drop: bool, packets: &[(u32, Loc)]| {
		let mut buf = ReceiveBuffer::new(TimeBase::new(start), release, late_drop, SeqNumber(0), PacketCount(64));
		for &(seq, message_loc) in packets {
			let data = DataPacket {
				seq_number: SeqNumber(seq),
				message_loc,
				payload: Bytes::from(vec![seq as u8]),
				..basic_pack()
			};
			buf.push_packet(start, data).unwrap();
		}
		buf.finish();
		buf.assert_bounded();
		assert!(!buf.store.has_loss());
		assert_eq!(buf.pop_next_message(start), Ok(None));
		let mut messages = Vec::new();
		while let Some((_, message)) = buf.pop_next_message(start.saturating_add(release)).unwrap() {
			messages.push(message.to_vec());
		}
		assert!(buf.store.is_drained(), "{buf:?}");
		(messages, buf.store.drops())
	};

	// 1 and 2 are lost, and 4 is a message whose end never came.
	let packets = [(0, Loc::ONLY), (3, Loc::ONLY), (4, Loc::FIRST)];
	assert_eq!(run(true, &packets), (vec![vec![0], vec![3]], 3));
	// Playout may not skip a loss without late drop, so 3 can't be delivered either.
	assert_eq!(run(false, &packets), (vec![vec![0]], 4));

	// 2 is lost out of the message from 1 to 3.
	let packets = [(0, Loc::ONLY), (1, Loc::FIRST), (3, Loc::LAST), (4, Loc::ONLY)];
	assert_eq!(run(true, &packets), (vec![vec![0], vec![4]], 3));
	assert_eq!(run(false, &packets), (vec![vec![0]], 4));

	// A trailing LAST with no FIRST must not hold the buffer open.
	assert_eq!(run(false, &[(0, Loc::ONLY), (1, Loc::LAST)]), (vec![vec![0]], 1));

	// Nothing can be delivered.
	assert_eq!(run(true, &[(5, Loc::FIRST)]), (vec![], 6));
	assert_eq!(run(false, &[(5, Loc::ONLY)]), (vec![], 6));
}

mod slots {
	use proptest::prelude::*;

	use super::*;

	#[derive(Clone, Copy, Debug, Eq, PartialEq)]
	enum Slot {
		Lost,
		Received,
		Dropped,
	}

	#[derive(Clone, Debug)]
	enum Op {
		Push(u32),
		Drop(i32, u32),
	}

	const WINDOW: u32 = 24;

	fn op() -> impl Strategy<Value = Op> {
		prop_oneof![
			3 => (0..WINDOW + 4).prop_map(Op::Push),
			1 => (-3..WINDOW as i32, 0..10u32).prop_map(|(from, len)| Op::Drop(from, len)),
		]
	}

	proptest! {
		/// The buffer agrees with one slot per sequence number on what is missing, whatever
		/// arrives or is dropped in whatever order, and across the wrap.
		#[test]
		fn runs_match_one_slot_per_packet(
			wrap in 0..WINDOW,
			ops in prop::collection::vec(op(), 0..60),
		) {
			let now = Instant::ZERO;
			let base = SeqNumber(SeqNumber::MAX - 1) - wrap;
			let mut buf = ReceiveBuffer::new(TimeBase::new(now), Duration::from_secs(1), true, base, PacketCount(WINDOW.into()));
			// The slots from `base`, and how many at the front are gone.
			let mut slots: Vec<Slot> = Vec::new();
			let mut gone = 0;
			for op in ops {
				match op {
					Op::Push(offset) => {
						let index = gone + offset as usize;
						let data = DataPacket { seq_number: base + index as u32, ..basic_pack() };
						let result = buf.push_packet(now, data);
						if offset >= WINDOW && (slots.len() > gone) {
							prop_assert!(result.is_err());
						} else if index >= slots.len() {
							prop_assert!(result.is_ok());
							// An empty buffer resumes at a packet past its window.
							if offset >= WINDOW {
								gone = index;
							}
							slots.resize(index, Slot::Lost);
							slots.push(Slot::Received);
						} else {
							// Only a packet still missing is taken.
							prop_assert_eq!(result.is_ok(), slots[index] == Slot::Lost);
							if result.is_ok() {
								slots[index] = Slot::Received;
							}
						}
					}
					Op::Drop(from, len) => {
						let from = gone as i64 + i64::from(from);
						let first = if from < 0 { base - (-from) as u32 } else { base + from as u32 };
						let mut count = 0;
						for index in from.max(gone as i64)..(from + i64::from(len)).min(slots.len() as i64) {
							let slot = &mut slots[index as usize];
							if *slot == Slot::Lost {
								*slot = Slot::Dropped;
								count += 1;
							}
						}
						prop_assert_eq!(buf.drop_packets(first..first + len), count);
						if count > 0 {
							gone += slots[gone..].iter().take_while(|slot| **slot == Slot::Dropped).count();
						}
					}
				}
				buf.assert_bounded();
				let missing: Vec<_> = (gone..slots.len())
					.filter(|index| slots[*index] == Slot::Lost)
					.map(|index| base + index as u32)
					.collect();
				let first = missing.first().copied().unwrap_or(base + slots.len() as u32);
				prop_assert_eq!(buf.next_ack_dsn(), first);
				prop_assert_eq!(buf.store.available(), WINDOW as usize - (slots.len() - gone));
				let later = now.saturating_add(Duration::from_secs(1));
				let reported = buf.clone().prepare_loss_list(later, TimeSpan::from_millis(1), usize::MAX);
				prop_assert_eq!(reported, (!missing.is_empty()).then(|| missing.iter().collect()));
			}
		}
	}
}

/// Media after a silence longer than half the 32-bit timestamp's range is still on time, whatever the
/// peer sent in between, such as only its ACKs.
#[test]
fn media_after_a_long_silence_is_on_time() {
	let latency = Duration::from_millis(120);
	let mut now = Instant::ZERO;
	let mut timestamp = TimeStamp::MIN;
	let clock = TimeBase::at(now, timestamp);
	let mut buf = ReceiveBuffer::new(clock, latency, true, SeqNumber(0), PacketCount(8));
	for (number, minutes) in [(0, 0), (1, 40), (2, 200)] {
		let silence = Duration::from_secs(minutes * 60);
		now = now.saturating_add(silence);
		timestamp = timestamp + silence;
		let data = DataPacket {
			seq_number: SeqNumber(number),
			timestamp,
			..basic_pack()
		};
		buf.push_packet(now, data).unwrap();
		let due = now.saturating_add(latency);
		assert_eq!(buf.next_message_release_time(), Some(due));
		assert!(matches!(buf.pop_next_message(due), Ok(Some((sent, _))) if sent == now));
	}
}
