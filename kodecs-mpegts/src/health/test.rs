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
