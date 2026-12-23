use std::time::Duration;

use super::simulator::*;
use crate::{Instant, options::PacketCount};

#[test]
fn timestamp_rollover() {
	const PACKET_RATE: u32 = 10; // 10 packet/s
	// Just past the 2^32 microseconds (71.6 minutes) a timestamp wraps at.
	const STREAM_DURATION: u32 = 75 * 60;

	let count = STREAM_DURATION * PACKET_RATE;
	let start = Instant::from_elapsed(Duration::from_micros(u32::MAX as u64));
	let link = Link::clean(Duration::from_millis(10));
	let mut simulation = Simulation::new(start, Duration::from_millis(20), PacketCount(8192), link, 0);

	let mut received = Vec::new();
	let wakes = simulation.run(count, Duration::from_secs(1) / PACKET_RATE, |_, _, number| {
		received.push(number)
	});
	assert!(received.into_iter().eq(1..=count), "every payload arrives in order");
	// About ten wakes a packet; a timer that fires every pacing period instead would take
	// millions, and minutes.
	assert!(wakes < 600_000, "woke {wakes} times");
}
