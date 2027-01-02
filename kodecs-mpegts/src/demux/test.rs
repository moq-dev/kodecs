use crate::packet::Pid;

#[test]
fn stream_state_keeps_its_auto_traits() {
	fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
	check::<super::Demux>();
	check::<crate::video::Clock>();
	check::<crate::video::Assembly>();
	check::<crate::schedule::Schedule>();
	check::<crate::schedule::Pace>();
	check::<crate::schedule::Tables>();
	check::<crate::schedule::Si>();
	check::<crate::clock::ProgramClock>();
	check::<crate::clock::Liveness>();
	check::<crate::clock::PtsUnwrap>();
	check::<crate::clock::Span>();
	check::<crate::release_clock::Clock>();
	check::<crate::mux_rate::Meter>();
	check::<crate::health::Multiplex>();
	check::<crate::packet::Framer>();
	check::<crate::packet::PatReader>();
	check::<crate::packet::SectionReassembler>();
	check::<crate::pes::Staging>();
	check::<crate::pes::Sections>();
	check::<crate::step::Steps>();
}

/// Input that never frames a packet keeps no arrival record once drained.
#[test]
fn junk_keeps_no_arrival_history() {
	let mut demux = super::Demux::default();
	for _ in 0..100 {
		demux.push(&[0; 1_000], std::time::Instant::now().into());
		while demux.next().unwrap().is_some() {}
		demux.drain();
	}
	assert!(demux.held() < 188, "held {} bytes", demux.held());
	assert!(demux.arrivals.len() <= 1, "{} arrival records", demux.arrivals.len());
}

#[test]
fn restart_preserves_completion_times_and_cached_pcr() {
	use crate::demux::{Arrival, Demux};
	use crate::write::{NULL_PACKET, adaptation_packet};
	use std::time::{Duration, Instant, SystemTime};
	let start = Instant::now();
	let t = Arrival {
		arrival: start + Duration::from_millis(4),
		sent: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(7)),
	};
	let mut demux = Demux::default();
	let pcr = adaptation_packet(Pid(42), Some(27_000_001));
	demux.push(&NULL_PACKET, start.into());
	demux.push(&pcr[..70], start.into());
	demux.push(&pcr[70..], t);
	demux.push(&NULL_PACKET, (start + Duration::from_millis(10)).into());
	assert_eq!(demux.next().unwrap().unwrap().pid, Pid(0x1fff));
	let remainder = demux.remainder();
	let bytes: Vec<u8> = remainder.iter().flat_map(|(bytes, _)| bytes.to_vec()).collect();
	assert_eq!(bytes, [pcr, NULL_PACKET].concat());
	let mut replay = Demux::default();
	for (bytes, stamp) in remainder {
		replay.push(&bytes, stamp)
	}
	let packet = replay.next().unwrap().unwrap();
	assert_eq!((packet.arrival, packet.sent), (t.arrival, t.sent));
	assert_eq!(replay.next().unwrap().unwrap().sent, None);
	let cached = replay.clock(Pid(42)).unwrap().last().unwrap();
	assert_eq!(
		(cached.arrival, cached.sent, cached.raw),
		(t.arrival, t.sent, 27_000_001)
	);
}

#[test]
fn corrupt_and_duplicate_pcr_packets_are_not_clock_samples() {
	use crate::demux::Demux;
	use crate::health::Continuation;
	use crate::write::adaptation_packet;
	let pid = Pid(42);
	let mut packet = adaptation_packet(pid, Some(27_000_001));
	// Keep the PCR adaptation field while adding a payload. Repeating its
	// counter is then a true retransmission rather than an adaptation-only repeat.
	packet[3] |= 0x10;
	packet[4] = 7;
	let mut demux = Demux::default();

	let mut corrupt = packet;
	corrupt[1] |= 0x80;
	corrupt[3] = corrupt[3].wrapping_add(1);
	let mut malformed = adaptation_packet(pid, Some(27_000_002));
	malformed[4] = 182;
	demux.push(
		&[packet, packet, corrupt, malformed].concat(),
		std::time::Instant::now().into(),
	);
	let first = demux.next().unwrap().unwrap();
	assert!(first.pcr.is_some());

	// An identical counter and payload is a retransmission, even though it still
	// contains syntactically valid PCR bytes.
	let duplicate = demux.next().unwrap().unwrap();
	assert_eq!(duplicate.continuation, Continuation::Duplicate);
	assert!(duplicate.pcr.is_none());

	let corrupt = demux.next().unwrap().unwrap();
	assert_eq!(corrupt.continuation, Continuation::Corrupt);
	assert!(corrupt.pcr.is_none());

	let malformed = demux.next().unwrap().unwrap();
	assert!(malformed.pcr.is_none());
}

/// A table refused is a change again once all of it comes round, not at its first section.
#[test]
fn a_refused_pat_reads_as_a_change_again() {
	use crate::demux::Demux;
	use crate::psi;
	use crate::write::section_packets;
	let mut ts = Vec::new();
	for number in 0..2 {
		let mut section = vec![
			psi::PAT_TABLE_ID,
			0xb0,
			13,
			0,
			1,
			0xc1,
			number,
			1,
			0,
			number + 1,
			0xe1,
			0,
		];
		section.extend(psi::checksum(&section).to_be_bytes());
		section_packets(&mut ts, Pid(0), &section, false).unwrap();
	}
	let mut cc = 0;
	let mut demux = Demux::default();
	let mut cycle = |demux: &mut Demux| {
		for packet in ts.as_chunks_mut::<{ crate::packet::PACKET_SIZE }>().0 {
			packet[3] = packet[3] & 0xf0 | cc;
			cc = (cc + 1) & 0x0f;
		}
		demux.push(&ts, std::time::Instant::now().into());
		std::iter::from_fn(|| demux.next().unwrap().map(|packet| packet.pat)).collect::<Vec<_>>()
	};
	let first = cycle(&mut demux);
	assert!(
		matches!(first[..], [None, Some(psi::PatUpdate::Changed(_))]),
		"{first:?}"
	);
	let repeated = [Some(psi::PatUpdate::Repeated), Some(psi::PatUpdate::Repeated)];
	assert_eq!(cycle(&mut demux), repeated);
	demux.refuse_pat();
	assert_eq!(cycle(&mut demux), first);
	assert_eq!(cycle(&mut demux), repeated);
}

/// A packet on one of a few PIDs, as a lossy, repeating or flagged input leaves it.
fn packets() -> impl proptest::strategy::Strategy<Value = Vec<u8>> {
	use proptest::prelude::*;
	// The PID, the counter's step, the adaptation control, the flags, and the fill.
	let packet = (
		0u16..3,
		prop_oneof![6 => Just(1u8), 2 => Just(0), 1 => 2u8..16],
		prop_oneof![6 => Just(1u8), 1 => Just(2), 1 => Just(3), 1 => Just(0)],
		prop_oneof![8 => Just((false, false)), 1 => Just((true, false)), 1 => Just((false, true))],
		0u8..2,
	);
	proptest::collection::vec(packet, 2..40).prop_map(|packets| {
		let mut counters = [0u8; 3];
		let mut out = Vec::new();
		for (on, step, control, (corrupt, broken), fill) in packets {
			let cc = &mut counters[usize::from(on)];
			*cc = (*cc + step) & 0x0f;
			let pid = [0x100, 0x101, Pid::NULL.as_u16()][usize::from(on)];
			let mut pkt = [fill; 188];
			pkt[..4].copy_from_slice(&[
				0x47,
				u8::from(corrupt) << 7 | (pid >> 8) as u8,
				pid as u8,
				control << 4 | *cc,
			]);
			if control & 2 != 0 {
				pkt[4] = if control == 2 { 183 } else { 1 };
				pkt[5] = u8::from(broken) << 7;
			}
			out.extend(pkt);
		}
		out
	})
}

proptest::proptest! {
	/// Whatever was routed, reading ahead gives each packet the verdict routing it will, across a
	/// PID that changes route on the way, and counts nothing.
	#[test]
	fn reading_ahead_judges_as_routing_does(ts in packets(), restart in 0usize..40) {
		use crate::demux::Demux;
		let count = ts.len() / 188;
		let routed = |ahead: usize| {
			let mut demux = Demux::default();
			demux.push(&ts, std::time::Instant::now().into());
			let mut verdicts = Vec::new();
			for at in 0..count {
				if at == restart {
					demux.restart(Pid(0x100));
				}
				if at == ahead {
					let (front, mut cursor) = demux.front().unwrap();
					let front = front.continuation;
					for next in at..count {
						if next == restart && next > at {
							cursor.restart(Pid(0x100)).unwrap();
						}
						verdicts.push(demux.peek(&mut cursor).unwrap().unwrap().continuation);
					}
					assert!(demux.peek(&mut cursor).unwrap().is_none());
					assert_eq!(front, verdicts[at]);
					return (verdicts, demux.errors());
				}
				verdicts.push(demux.next().unwrap().unwrap().continuation);
			}
			(verdicts, demux.errors())
		};
		let (whole, errors) = routed(count);
		for ahead in 0..count {
			let (verdicts, before) = routed(ahead);
			proptest::prop_assert_eq!(&verdicts, &whole, "read ahead from {}", ahead);
			proptest::prop_assert!(before.totals().continuity_count_error <= errors.totals().continuity_count_error);
			if ahead == 0 {
				proptest::prop_assert_eq!(before, super::Errors::default(), "reading ahead counted");
			}
		}
	}
}

/// A PID that changes route takes the section partial on it along, since the next packet no
/// longer says whether it follows on.
#[test]
fn a_restart_drops_the_section_begun() {
	use crate::demux::Demux;
	use crate::write::section_packets;
	for pid in [Pid::PAT, Pid(0x11)] {
		let table = |fill: u8| {
			let mut section = vec![if pid == Pid::PAT { 0 } else { 0x42 }, 0xb0, 200, 0, 1, 0xc1, 0, 0];
			section.resize(199, fill);
			section.extend(crate::psi::checksum(&section).to_be_bytes());
			let mut ts = Vec::new();
			section_packets(&mut ts, pid, &section, false).unwrap();
			assert_eq!(ts.len(), 2 * 188);
			ts[188 + 3] |= 1;
			ts
		};
		let (first, second) = (table(0), table(1));
		let read = |restart: bool| {
			let mut demux = Demux::new(true);
			// The end of one section and, 16 packets later, the end of another: the counter agrees.
			demux.push(
				&[&first[..188], &second[188..]].concat(),
				std::time::Instant::now().into(),
			);
			demux.next().unwrap().unwrap();
			if restart {
				demux.restart(pid);
			}
			let sections = demux.next().unwrap().unwrap().sections.len();
			(sections, demux.crc_errors().values().sum::<u64>())
		};
		let spliced = if pid == Pid::PAT { (0, 1) } else { (1, 0) };
		assert_eq!((read(false), read(true)), (spliced, (0, 0)), "PID {pid}");
	}
}

#[test]
fn a_drain_preserves_each_unread_chunk_and_the_next_complete_packet_offset() {
	use super::{Arrival, Demux};
	use crate::write::NULL_PACKET;
	use std::time::{Duration, Instant};
	let now = Instant::now();
	let times = [0, 1, 2].map(|ms| Arrival::from(now + Duration::from_millis(ms)));
	for cut in 1..NULL_PACKET.len() {
		let mut demux = Demux::default();
		demux.push(&[0; 5], times[0]);
		demux.push(&NULL_PACKET, times[0]);
		demux.push(&NULL_PACKET[..cut], times[1]);
		let first = demux.next().unwrap().unwrap();
		assert_eq!((first.offset, first.count, first.arrival), (5, 1, times[0].arrival));
		demux.drain();
		demux.push(&NULL_PACKET[cut..], times[2]);
		let chunks = demux.remainder();
		assert_eq!(chunks.len(), 2);
		assert_eq!((chunks[0].0.as_ref(), chunks[0].1), (&NULL_PACKET[..cut], times[1]));
		assert_eq!((chunks[1].0.as_ref(), chunks[1].1), (&NULL_PACKET[cut..], times[2]));
		let next = demux.next().unwrap().unwrap();
		assert_eq!((next.offset, next.count, next.arrival), (193, 2, times[2].arrival));
		assert!(demux.remainder().is_empty());
	}
}

/// Seeded oracle driving 24 PIDs through `Demux` (`DemuxCore` / `PidIndex`) to exercise
/// open-addressed rehash on both `ContinuityTable` and `ErrorCounts`, plus `front`/`peek` parity.
#[test]
fn demux_pid_index_matches_oracle_across_rehash() {
	use super::Demux;
	use crate::health::Multiplex;
	use crate::packet::TsPacket;
	use std::time::Instant;

	let mut seed = 0x7777_1234_abcd_ef01u64;
	let mut next = || {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		seed
	};
	let count = if cfg!(miri) { 64 } else { 240 };
	let mut ts = Vec::with_capacity(count * 188);
	let mut pkts = Vec::with_capacity(count);
	for i in 0..count {
		// First 24 packets touch 24 distinct PIDs to guarantee PidIndex rehash (16 -> 32 -> 64).
		let pid = if i < 24 {
			0x100u16 + i as u16
		} else {
			0x100u16 + (next() % 24) as u16
		};
		let cc = (next() & 0x0f) as u8;
		let tei = if i < 24 || next() % 9 == 0 { 0x80 } else { 0 };
		let mut p: TsPacket = [0x33; 188];
		p[0] = 0x47;
		p[1] = tei | ((pid >> 8) as u8 & 0x1f);
		p[2] = pid as u8;
		p[3] = 0x10 | cc;
		p[4] = next() as u8;
		ts.extend_from_slice(&p);
		pkts.push(p);
	}
	let mut demux = Demux::default();
	let mut oracle = Multiplex::default();
	demux.push(&ts, Instant::now().into());
	let (_, mut cursor) = demux.front().unwrap();
	let mut peeked = Vec::with_capacity(count);
	while let Some(ahead) = demux.peek(&mut cursor).unwrap() {
		peeked.push(ahead.continuation);
	}
	assert_eq!(peeked.len(), count);
	for (idx, pkt) in pkts.iter().enumerate() {
		let routed = demux.next().unwrap().unwrap();
		let expected = oracle.packet(pkt);
		assert_eq!(routed.continuation, expected, "packet {idx}");
		assert_eq!(peeked[idx], expected, "peek {idx}");
	}
	assert!(demux.next().unwrap().is_none());
	let got_err = demux.errors();
	let exp_err = oracle.errors();
	for p in 0x100u16..0x118 {
		let pid = Pid(p);
		let got_cc = got_err.pids().get(&pid).map_or(0, |e| e.continuity_count_error);
		let exp_cc = exp_err.pids().get(&pid).map_or(0, |e| e.continuity_count_error);
		let got_tei = got_err.pids().get(&pid).map_or(0, |e| e.transport_error);
		let exp_tei = exp_err.pids().get(&pid).map_or(0, |e| e.transport_error);
		assert_eq!((got_cc, got_tei), (exp_cc, exp_tei), "errors for {pid}");
	}
}
