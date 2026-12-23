// lossy tests based on protocol to be fully deterministic

use std::{collections::VecDeque, time::Duration};

use super::simulator::*;
use crate::{Instant, options::PacketCount};

#[test]
fn lossy_deterministic() {
	for seed in [13858442656353620955, 3330590297113083014, 11174431011217123256] {
		do_lossy_test(seed, 10_000);
	}
}

fn do_lossy_test(seed: u64, count: u32) {
	let delay_mean = Duration::from_millis(20);
	let link = Link::lossy(delay_mean, Duration::from_millis(4), 0.06);
	let mut simulation = Simulation::new(Instant::ZERO, Duration::from_secs(1), PacketCount(8192), link, seed);

	let mut received = 0;
	let mut last = 0;
	simulation.run(count, Duration::from_millis(1), |now, at, number| {
		let latency = now - at;
		assert!(
			Duration::from_millis(700) < latency && latency < Duration::from_millis(1300),
			"Latency not in tolerance zone: {latency:?}"
		);
		assert!(number > last, "{number} after {last}");
		last = number;
		received += 1;
	});
	assert!(count - received < 15, "released {received} of {count}");

	// Each side reports the round trip its role measures, and none the other way: the receiver
	// times ACK to ACK2, the sender reads the estimate each ACK carries, so the two agree on the
	// link's two-way mean.
	let (sent, got) = (
		simulation.sender.stats(Instant::ZERO),
		simulation.receiver.stats(Instant::ZERO),
	);
	let (tx, rx) = (sent.tx_average_rtt.unwrap(), got.rx_average_rtt.unwrap());
	assert!(tx.abs_diff(rx) < Duration::from_millis(5), "{tx:?} against {rx:?}");
	for rtt in [tx, rx] {
		assert!(rtt.abs_diff(2 * delay_mean) < Duration::from_millis(10), "{rtt:?}");
	}
	assert_eq!((sent.rx_average_rtt, got.tx_average_rtt), (None, None));
	// A 6% loss makes the sender repeat packets, and it counts every repeated byte it put out.
	assert_ne!(simulation.retransmitted_bytes, 0);
	assert_eq!(sent.tx_retransmit_bytes, simulation.retransmitted_bytes);
}

/// 50 MB/s of the largest packets, had the payloads been that long: the rate is what matters here.
#[test]
fn high_bandwidth_deterministic() {
	const PACKETS_PER_SECOND: u32 = 50_000_000 / 1316;
	const WINDOW: Duration = Duration::from_secs(1);
	let count = 100_000;
	let latency = Duration::from_secs(1);
	let link = Link::lossy(Duration::from_millis(10), Duration::from_millis(1), 0.005);
	// Twice the latency's worth, to be safe.
	let buffer = PacketCount(2 * u64::from(PACKETS_PER_SECOND));
	let mut simulation = Simulation::new(Instant::ZERO, latency, buffer, link, 13087270514753106960);

	let mut window = VecDeque::new();
	let mut received = 0;
	simulation.run(count, Duration::from_secs(1) / PACKETS_PER_SECOND, |_, at, number| {
		window.push_back(at);
		while window.front().is_some_and(|first| at - *first > WINDOW) {
			window.pop_front();
		}
		received += 1;
		assert_eq!(number, received, "nothing is lost");
		if received >= count / 2 {
			let rate = window.len() as f64 / f64::from(PACKETS_PER_SECOND);
			assert!(
				(0.9..1.1).contains(&rate),
				"released at {rate} of the rate it was sent at"
			);
		}
	});
	assert_eq!(received, count);
}
