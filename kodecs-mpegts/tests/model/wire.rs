//! Reading and building packets without the crate's own parsers, which the models check.

use kodecs_mpegts::Pid;
use kodecs_mpegts::packet::TsPacket;

/// The PCR clock, in Hz.
pub const PCR_HZ: u64 = 27_000_000;
/// A PCR wraps at 33 bits of 90 kHz, each 300 ticks.
pub const PCR_WRAP: u64 = (1 << 33) * 300;

pub fn pid(value: u16) -> Pid {
	Pid::new(value).unwrap()
}

/// `bytes` as whole packets.
pub fn packets(bytes: &[u8]) -> &[TsPacket] {
	let (packets, tail) = bytes.as_chunks();
	assert!(tail.is_empty(), "output is not whole packets");
	packets
}

pub fn payload(packet: &TsPacket) -> &[u8] {
	match packet[3] >> 4 & 3 {
		1 => &packet[4..],
		3 => &packet[5 + usize::from(packet[4])..],
		_ => &[],
	}
}

/// Whether a PES or section starts in `packet`.
pub fn starts(packet: &TsPacket) -> bool {
	packet[1] & 0x40 != 0
}

pub fn pcr(packet: &TsPacket) -> Option<u64> {
	if packet[3] & 0x20 == 0 || packet[4] < 7 || packet[5] & 0x10 == 0 {
		return None;
	}
	let base =
		packet[6..10].iter().fold(0, |base, &byte| base << 8 | u64::from(byte)) << 1 | u64::from(packet[10] >> 7);
	Some(base * 300 + (u64::from(packet[10] & 1) << 8 | u64::from(packet[11])))
}

#[path = "../section/mod.rs"]
mod section;
pub use section::section;
