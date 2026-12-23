use std::time::Duration;

use super::simulator::*;
use crate::{Instant, options::PacketCount};

/// A 1.5 s delay leaves 2 s of latency no time to repair anything, so what is lost or overtaken by
/// more than the rest is dropped, and all else is released in order.
#[test]
fn not_enough_latency() {
	do_not_enough_latency(14133229019647651772, 200);
	for seed in [7252484344775749023, 6785379667375872404, 12543789221422496569] {
		do_not_enough_latency(seed, 1000);
	}
}

fn do_not_enough_latency(seed: u64, count: u32) {
	let link = Link::lossy(Duration::from_millis(1500), Duration::from_millis(200), 0.01);
	let mut simulation = Simulation::new(Instant::ZERO, Duration::from_secs(2), PacketCount(8192), link, seed);

	let mut received = Vec::new();
	simulation.run(count, Duration::from_millis(10), |_, _, number| received.push(number));
	assert!(
		received.is_sorted_by(|a, b| a < b),
		"released out of order: {received:?}"
	);
	assert!(received.last().is_some_and(|last| *last <= count));
	assert!(
		received.len() > count as usize * 2 / 3,
		"received {} of {count}",
		received.len()
	);
	assert!(received.len() < count as usize, "nothing was lost for good");
}
