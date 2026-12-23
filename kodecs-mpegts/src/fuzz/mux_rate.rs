//! `mpegts_mux_rate`: a published rate and then operations, each `kind value...`. Even kinds are
//! one PCR step, and odd ones a constant-rate multiplex the meter has to measure.

use super::usage::{Cap, measure};
use super::{Input, Rng};
use crate::mux_rate::{MAX_INTERVAL, Meter, PACKET_BITS, PCR_WRAP};
use crate::schedule::MAX_MUX_RATE;

const HZ: u64 = 27_000_000;

/// One operation can be thousands of PCRs, so only the most an input may ask for is bounded.
const RUNS: usize = 16;
const CAP: Cap = Cap {
	peak: (1 << 12, 16),
	allocated: (1 << 16, 64),
	work: (1 << 18, 8),
};

/// Pace PCRs every `interval` packets at `rate` from `pcr` and `packets` for four windows, and
/// check that the meter settles on the rate.
fn constant(meter: &mut Meter, pcr: &mut u64, packets: &mut u64, rate: u64, interval: u64) {
	let ticks = |packets: u64| (u128::from(packets) * u128::from(PACKET_BITS * HZ) / u128::from(rate)) as u64;
	// At least 5 ms apart, so a window is a bounded number of PCRs, and never a gap.
	let least = (rate / 200).div_ceil(PACKET_BITS).max(1);
	let most = (rate * 9 / 10 / PACKET_BITS).max(1);
	let interval = interval.clamp(least, most.max(least));
	if ticks(interval) >= MAX_INTERVAL {
		return;
	}
	let (from, start) = (*pcr % PCR_WRAP, *packets);
	let mut sent = 0;
	while ticks(sent) < 8 * HZ {
		meter.pcr((from + ticks(sent)) % PCR_WRAP, start + sent);
		sent += interval;
	}
	let published = meter.published().expect("a constant rate is measured");
	// An old rate stands while the new one is no more than a hundredth of it below.
	let off = published.abs_diff(rate);
	assert!(
		off <= rate.max(published) / 100 + PACKET_BITS,
		"measured {published} b/s on a multiplex of {rate}"
	);
	(*pcr, *packets) = ((from + ticks(sent)) % PCR_WRAP, start + sent);
}

fn run(input: &[u8]) -> bool {
	let mut input = Input(input);
	let Some(published) = input.array().map(u32::from_le_bytes) else {
		return false;
	};
	let mut meter = Meter::measured(Some(published.into()));
	let (mut pcr, mut packets, mut runs) = (0u64, 0u64, 0);
	while let Some(kind) = input.u8() {
		let before = meter.published();
		if kind % 2 == 1 && runs < RUNS {
			let Some([a, b, c, d]) = input.array() else { break };
			let rate = (50_000 + u64::from(u32::from_le_bytes([a, b, c, 0])) * 64).min(MAX_MUX_RATE);
			constant(&mut meter, &mut pcr, &mut packets, rate, d.into());
			runs += 1;
			continue;
		}
		let Some([a, b, c, d]) = input.array() else { break };
		let step = u64::from(u32::from_le_bytes([a, b, c, 0]));
		match kind >> 1 & 7 {
			0 => {
				meter.discontinuity();
				assert_eq!(meter.published(), before, "a break changed the rate");
				assert!(!meter.started());
			}
			// Backwards, or far past a gap.
			1 => pcr = pcr.wrapping_sub(step << (d % 40)),
			// The input's own count can restart.
			2 => packets = step,
			_ => {
				pcr = (pcr % PCR_WRAP + step) % PCR_WRAP;
				packets = packets.saturating_add(u64::from(d) << (kind >> 4));
			}
		}
		let changed = meter.pcr(pcr, packets);
		assert_eq!(changed, meter.published() != before, "a change went unreported");
		assert_ne!(meter.published(), Some(0), "a multiplex of no rate");
	}
	true
}

pub fn mux_rate(input: &[u8]) -> bool {
	let (ran, usage) = measure(|| run(input));
	CAP.check(input.len(), usage);
	ran
}

pub(super) fn seeds() -> Vec<Vec<u8>> {
	let mut out = vec![
		// 3.8 Mb/s, then 1% above it, then 40 Mb/s.
		[
			&[0; 4][..],
			&[1, 0, 0xe8, 0, 20],
			&[1, 0, 0xeb, 0, 20],
			&[1, 0, 0, 10, 200],
		]
		.concat(),
		// The fastest rate, and the slowest.
		[&[0; 4][..], &[1, 0xff, 0xff, 0xff, 0], &[1, 0, 0, 0, 1]].concat(),
	];
	for seed in 0..6 {
		let mut rng = Rng::new(seed);
		let mut input = vec![0x80, 0x96, 0x98, 0];
		for _ in 0..200 {
			let jitter = 675_000 + (rng.draw() % 40_000) as u32;
			let [a, b, c, _] = jitter.to_le_bytes();
			let kind = if rng.draw().is_multiple_of(50) { 0 } else { 6 };
			input.extend([kind, a, b, c, 60 + (rng.draw() % (1 + usize::from(seed) * 8)) as u8]);
		}
		out.push(input);
	}
	out
}
