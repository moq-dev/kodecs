use crate::packet::Pid;
/// Input that never frames a packet keeps no arrival record once drained.
#[test]
fn junk_keeps_no_arrival_history() {
	let mut demux = super::Demux::default();
	for _ in 0..100 {
		demux.push(&[0; 1_000], std::time::Instant::now().into());
		while demux.next().is_some() {}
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
	assert_eq!(demux.next().unwrap().pid, Pid(0x1fff));
	let remainder = demux.remainder();
	let bytes: Vec<u8> = remainder.iter().flat_map(|(bytes, _)| bytes.to_vec()).collect();
	assert_eq!(bytes, [pcr, NULL_PACKET].concat());
	let mut replay = Demux::default();
	for (bytes, stamp) in remainder {
		replay.push(&bytes, stamp)
	}
	let packet = replay.next().unwrap();
	assert_eq!((packet.arrival, packet.sent), (t.arrival, t.sent));
	let second = replay.next().unwrap();
	assert_eq!(second.sent, None);
	let cached = second.pcrs[&Pid(42)];
	assert_eq!(
		(cached.arrival, cached.sent, cached.raw),
		(t.arrival, t.sent, 27_000_001)
	);
}

/// Raw PCRs from `Demux::pcrs` locate bytes across the 33-bit wrap once `Placement` unwraps them.
#[test]
fn pcrs_locate_across_the_pcr_wrap() {
	use crate::clock::{PCR_OFFSET, Placement, locate};
	use crate::demux::Demux;
	use crate::mux_rate::PCR_WRAP;
	use crate::packet::PACKET_SIZE;
	use crate::write::{NULL_PACKET, adaptation_packet};
	use std::collections::VecDeque;
	let now = std::time::Instant::now();
	let mut demux = Demux::default();
	let mut placement = Placement::default();
	let mut samples = VecDeque::new();
	for raw in [PCR_WRAP - 1_000, 1_000] {
		demux.push(&adaptation_packet(Pid(42), Some(raw)), now.into());
		demux.push(&NULL_PACKET, now.into());
		let pcr = demux.next().unwrap().pcrs[&Pid(42)];
		assert_eq!(pcr.raw, raw);
		samples.push_back(placement.pcr(pcr.raw, pcr.at));
		assert!(demux.next().is_some());
	}
	// The second PCR sits two packets after the first and 2,000 ticks later across the wrap,
	// so the byte between them is exactly 1,000 ticks past the first.
	let first = samples[0];
	assert_eq!(samples[1].at - first.at, 2 * PACKET_SIZE as u64);
	assert_eq!(first.at, PCR_OFFSET);
	assert_eq!(
		locate(first.at + PACKET_SIZE as u64, &samples),
		Some(first.ticks + 1_000)
	);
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
		section.extend(psi::CRC.checksum(&section).to_be_bytes());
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
		std::iter::from_fn(|| demux.next().map(|packet| packet.pat)).collect::<Vec<_>>()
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
							cursor.restart(Pid(0x100));
						}
						verdicts.push(demux.peek(&mut cursor).unwrap().continuation);
					}
					assert!(demux.peek(&mut cursor).is_none());
					assert_eq!(front, verdicts[at]);
					return (verdicts, demux.errors().clone());
				}
				verdicts.push(demux.next().unwrap().continuation);
			}
			(verdicts, demux.errors().clone())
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
			section.extend(crate::psi::CRC.checksum(&section).to_be_bytes());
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
			demux.next().unwrap();
			if restart {
				demux.restart(pid);
			}
			let sections = demux.next().unwrap().sections.len();
			(sections, demux.pat_crc_error())
		};
		let spliced = if pid == Pid::PAT { (0, 1) } else { (1, 0) };
		assert_eq!((read(false), read(true)), (spliced, (0, 0)), "PID {pid}");
	}
}
