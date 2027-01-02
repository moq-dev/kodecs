use super::Continuation::{self, *};
use crate::packet::{Pid, TsPacket};

#[test]
fn a_held_packet_is_graded_only_when_consumed() {
	let mut sync = super::Sync::default();
	let mut errors = super::Errors::default();
	let good = [0x47; 188];
	for _ in 0..super::SYNC_ACQUIRED {
		sync.routed(&good, 0, &mut errors);
		sync.drained(&good, 188, &mut errors);
	}
	let bad = [0; 188];
	sync.drained(&bad, 0, &mut errors);
	assert_eq!(errors.sync_byte_error, 0);
	sync.drained(&bad, 188, &mut errors);
	assert_eq!(errors.sync_byte_error, 1);
}

/// A packet on [`PID`] with the adaptation field control `afc`.
fn packet(afc: u8, cc: u8) -> TsPacket {
	let mut packet = crate::write::adaptation_packet(PID, Some(27));
	packet[3] = afc << 4 | cc;
	packet
}

const PID: Pid = Pid(42);
const PAYLOAD: u8 = 1;
const CLOCK: u8 = 2;

/// Each packet's verdict, and the continuity errors counted through it.
fn judge(packets: impl IntoIterator<Item = TsPacket>) -> Vec<(Continuation, u64)> {
	let mut mux = super::Multiplex::default();
	let packets = packets.into_iter();
	packets
		.map(|packet| (mux.packet(&packet), mux.errors().totals().continuity_count_error))
		.collect()
}

#[test]
fn adaptation_only_repeats_the_counter_without_advancing_it() {
	let clocks = [(CLOCK, 14), (CLOCK, 14), (CLOCK, 15), (CLOCK, 15), (PAYLOAD, 0)];
	// Before a payload there is no counter to repeat.
	let unseeded = judge(clocks.map(|(afc, cc)| packet(afc, cc)));
	assert_eq!(unseeded, [(Contiguous, 0); 5]);

	// The payload of 15 was lost, which the first clock after it shows, and the next payload breaks
	// what was accumulating without counting it again.
	let seeded = judge(
		[(PAYLOAD, 14)]
			.into_iter()
			.chain(clocks)
			.map(|(afc, cc)| packet(afc, cc)),
	);
	let expected = [
		(Contiguous, 0),
		(Contiguous, 0),
		(Contiguous, 0),
		(Contiguous, 1),
		(Contiguous, 1),
		(Broken, 1),
	];
	assert_eq!(seeded, expected);
}

#[test]
fn a_loss_after_a_counted_one_counts_too() {
	// 15 was lost before the clock, and 0 after it.
	let seen = judge([packet(PAYLOAD, 14), packet(CLOCK, 15), packet(PAYLOAD, 1)]);
	assert_eq!(seen, [(Contiguous, 0), (Contiguous, 1), (Broken, 2)]);
	// Another clock says that more was lost.
	let seen = judge([
		packet(PAYLOAD, 1),
		packet(CLOCK, 2),
		packet(CLOCK, 3),
		packet(PAYLOAD, 4),
	]);
	assert_eq!(seen, [(Contiguous, 0), (Contiguous, 1), (Contiguous, 2), (Broken, 2)]);
}

/// An encoder that stamps 0 on every clock packet keeps its access units.
#[test]
fn a_constant_counter_on_clocks_breaks_no_payload() {
	let clock = || packet(CLOCK, 0);
	// The stream starts on one.
	let seen = judge([
		clock(),
		packet(PAYLOAD, 7),
		clock(),
		packet(PAYLOAD, 8),
		clock(),
		packet(PAYLOAD, 9),
	]);
	assert!(seen.iter().all(|(continuation, _)| *continuation == Contiguous));
	assert_eq!(seen.last().unwrap().1, 2, "each clock counts");

	// It resumes on one after a corrupt packet, or a declared break.
	let mut corrupt = packet(PAYLOAD, 8);
	corrupt[1] |= 0x80;
	let mut declared = clock();
	declared[5] |= 0x80;
	for (broken, continuation) in [(corrupt, Corrupt), (declared, Broken)] {
		let seen = judge([
			packet(PAYLOAD, 7),
			broken,
			clock(),
			packet(PAYLOAD, 12),
			packet(PAYLOAD, 13),
		]);
		assert_eq!(
			seen,
			[
				(Contiguous, 0),
				(continuation, 0),
				(Contiguous, 0),
				(Contiguous, 0),
				(Contiguous, 0)
			]
		);
	}

	// A lost payload still breaks at the next one, and a copy of the last is still one.
	let seen = judge([packet(PAYLOAD, 7), clock(), packet(PAYLOAD, 9)]);
	assert_eq!(seen, [(Contiguous, 0), (Contiguous, 1), (Broken, 2)]);
	let seen = judge([packet(PAYLOAD, 7), clock(), packet(PAYLOAD, 7), packet(PAYLOAD, 8)]);
	assert_eq!(
		seen,
		[(Contiguous, 0), (Contiguous, 1), (Duplicate, 1), (Contiguous, 1)]
	);
}

/// The section around such a clock arrives whole, and one around a loss does not.
#[test]
fn a_constant_counter_on_clocks_keeps_the_section_around_them() {
	let mut section = vec![7; 400];
	section[..3].copy_from_slice(&[0xfc, 0x31, 0x8d]);
	let mut bytes = Vec::new();
	crate::write::section_packets(&mut bytes, PID, &section, false).unwrap();
	let mut packets = bytes.as_chunks::<188>().0.to_vec();
	assert_eq!(packets.len(), 3);
	for (cc, packet) in (7..).zip(&mut packets) {
		packet[3] |= cc;
	}
	let read = |packets: &[TsPacket]| {
		let mut mux = super::Multiplex::default();
		let mut reader = crate::packet::SectionReassembler::default();
		let mut sections = Vec::new();
		for payload in packets {
			for packet in [&packet(CLOCK, 0), payload] {
				reader.push(packet, mux.packet(packet), &mut sections).unwrap();
			}
		}
		sections
	};
	assert_eq!(read(&packets), [section]);
	packets.remove(1);
	assert!(read(&packets).is_empty());
}

/// Seeded oracle for `Multiplex` across 24 PIDs exercising duplicates, TEI, discontinuity flags,
/// and restarts.
#[test]
fn multiplex_matches_per_pid_oracle_across_rehash() {
	use std::collections::HashMap;
	let mut mux = super::Multiplex::default();
	let mut oracle: HashMap<Pid, crate::engine::Continuity> = HashMap::new();
	let mut oracle_cc_errors: HashMap<Pid, u64> = HashMap::new();
	let mut oracle_tei_errors: HashMap<Pid, u64> = HashMap::new();

	let mut seed = 0x1337_beef_4242_0001u64;
	let mut next = || {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		seed
	};
	let steps = if cfg!(miri) { 70 } else { 350 };
	let mut last_pkts: HashMap<Pid, TsPacket> = HashMap::new();
	for _ in 0..steps {
		let pid = if next() % 11 == 0 {
			Pid::NULL
		} else {
			Pid((next() % 24) as u16 + 0x100)
		};
		if next() % 19 == 0 {
			mux.restart(pid);
			oracle.remove(&pid);
			continue;
		}
		let pkt = if next() % 5 == 0
			&& let Some(prev) = last_pkts.get(&pid)
		{
			*prev
		} else {
			let afc = match next() % 5 {
				0 => 2u8,
				1 => 3u8,
				_ => 1u8,
			};
			let cc = (next() & 0x0f) as u8;
			let mut p = [0x55u8; 188];
			p[0] = 0x47;
			let tei = if next() % 13 == 0 { 0x80 } else { 0 };
			p[1] = tei | ((pid.as_u16() >> 8) as u8 & 0x1f);
			p[2] = pid.as_u16() as u8;
			p[3] = (afc << 4) | cc;
			if afc == 2 {
				p[4] = 183;
				p[5] = if next() % 7 == 0 { 0x80 } else { 0 };
			} else if afc == 3 {
				p[4] = 1;
				p[5] = if next() % 7 == 0 { 0x80 } else { 0 };
			}
			p[10] = next() as u8;
			p
		};
		last_pkts.insert(pid, pkt);

		let got = mux.packet(&pkt);
		let exp = if pid == Pid::NULL {
			Contiguous
		} else {
			if pkt[1] & 0x80 != 0 {
				*oracle_tei_errors.entry(pid).or_default() += 1;
			}
			let state = oracle.entry(pid).or_default();
			let (chain, err) = state.observe(&pkt);
			if err {
				*oracle_cc_errors.entry(pid).or_default() += 1;
			}
			Continuation::of(chain)
		};
		assert_eq!(got, exp, "packet mismatch pid={pid}");
	}
	let errors = mux.errors();
	for p in 0x100u16..0x118 {
		let pid = Pid(p);
		let got_cc = errors.pids.get(&pid).map_or(0, |e| e.continuity_count_error);
		let got_tei = errors.pids.get(&pid).map_or(0, |e| e.transport_error);
		assert_eq!(got_cc, oracle_cc_errors.get(&pid).copied().unwrap_or(0), "cc {pid}");
		assert_eq!(got_tei, oracle_tei_errors.get(&pid).copied().unwrap_or(0), "tei {pid}");
	}
}

/// Seeded oracle verifying `damage::LogCore` matches a `BTreeMap` burst/flush model in PID order.
#[test]
fn damage_log_core_matches_btreemap_oracle() {
	use std::collections::BTreeMap;
	const INTERVAL: u128 = 1_000_000_000;
	let mut core = crate::engine::LogCore::new();
	let mut bursts: BTreeMap<u16, (u128, u64)> = BTreeMap::new();
	let mut next_flush: Option<u128> = None;

	let oracle_flush =
		|bursts: &mut BTreeMap<u16, (u128, u64)>, next_flush: &mut Option<u128>, now: u128| -> Vec<(u16, u64)> {
			if next_flush.is_none_or(|n| now < n) {
				return Vec::new();
			}
			let mut out = Vec::new();
			bursts.retain(|&pid, (last, pending)| {
				if *pending != 0 {
					out.push((pid, *pending));
					*pending = 0;
				}
				now.saturating_sub(*last) < INTERVAL
			});
			*next_flush = now.checked_add(INTERVAL).filter(|_| !bursts.is_empty());
			out
		};

	let mut seed = 0xda0a_9e01_cafe_1234u64;
	let mut next = || {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		seed
	};
	let mut now = 0u128;
	let steps = if cfg!(miri) { 60 } else { 300 };
	for _ in 0..steps {
		now += u128::from(next() % 450_000_000);
		let pid = (next() % 12) as u16 + 0x10;
		if next() % 5 == 0 {
			let got = core.flush(now).map_err(crate::Error::from).unwrap();
			let got_vec: Vec<_> = (0..got.len()).filter_map(|i| got.entry(i)).collect();
			let exp_vec = oracle_flush(&mut bursts, &mut next_flush, now);
			assert_eq!(got_vec, exp_vec, "flush at now={now}");
		} else {
			let (got, got_first) = core.record(pid, now).map_err(crate::Error::from).unwrap();
			let got_vec: Vec<_> = (0..got.len()).filter_map(|i| got.entry(i)).collect();
			let mut exp_vec = oracle_flush(&mut bursts, &mut next_flush, now);
			let exp_first = match bursts.entry(pid) {
				std::collections::btree_map::Entry::Occupied(mut e) => {
					let (last, pending) = e.get_mut();
					let first = now.saturating_sub(*last) >= INTERVAL;
					if first {
						if *pending != 0 {
							exp_vec.push((pid, *pending));
							*pending = 0;
						}
					} else {
						*pending = pending.saturating_add(1);
					}
					*last = now;
					first
				}
				std::collections::btree_map::Entry::Vacant(e) => {
					e.insert((now, 0));
					true
				}
			};
			if next_flush.is_none() {
				next_flush = now.checked_add(INTERVAL);
			}
			assert_eq!((got_vec, got_first), (exp_vec, exp_first), "record pid={pid} now={now}");
		}
	}
	// Final Drop-style zero-alloc drain matches remaining pending counts in ascending PID order.
	let mut got_drop = Vec::new();
	for i in 0..core.len() {
		if let Some(pair) = core.take_pending(i) {
			got_drop.push(pair);
		}
	}
	let exp_drop: Vec<_> = bursts
		.into_iter()
		.filter_map(|(pid, (_, pending))| (pending != 0).then_some((pid, pending)))
		.collect();
	assert_eq!(got_drop, exp_drop);
}
