use proptest::{array::uniform6, prop_oneof, proptest, strategy::Just};
use rand::{SeedableRng, rngs::StdRng};

use super::*;
use crate::tests::peer::{CALLER, LISTENER, Peer, seed_from_u64, transmit};

const START: Instant = Instant::from_elapsed(Duration::from_secs(1));

#[test]
fn auto_traits() {
	fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
	check::<Connection>();
	check::<Dial>();
	check::<crate::Listener>();
	check::<crate::Incoming>();
}

fn dial(local: Option<IpAddr>, config: &Config) -> Connection {
	let dial = Dial {
		remote: LISTENER.into(),
		local,
		stream_id: None,
		encryption: None,
	};
	Connection::dial(START, dial, config, seed_from_u64(1))
}

fn is_shutdown(datagram: &[u8]) -> bool {
	datagram.get(..2) == Some(&[0x80, 5])
}

/// A connection open at [`START`], with a listener that answers at once.
struct Open {
	connection: Connection,
	peer: Peer,
}

impl Open {
	fn new() -> Self {
		let mut open = Self {
			connection: dial(None, &Config::default()),
			peer: Peer::listening(START, &Config::default(), &mut StdRng::seed_from_u64(2)),
		};
		open.settle(START);
		let Some(Event::Connected(negotiated)) = open.connection.poll_event() else {
			panic!("the call connects");
		};
		assert_eq!(negotiated.latency(), Duration::from_millis(120));
		assert_eq!(negotiated.peer_latency(), Duration::from_millis(120));
		assert_eq!(negotiated.max_payload(), 1_316);
		open
	}

	/// Carry datagrams both ways until neither side has any at `now`.
	fn settle(&mut self, now: Instant) {
		loop {
			let mut out = Vec::new();
			self.connection.handle_timeout(now);
			while let Some(datagram) = transmit(&mut self.connection, now) {
				self.peer.handle(now, &datagram, &mut out);
			}
			self.peer.drive(now, &mut out);
			if out.is_empty() {
				return;
			}
			for datagram in out {
				self.connection
					.handle(now, Received::new(LISTENER.into(), None, &datagram[..]));
			}
		}
	}
}

#[test]
fn an_unanswered_call_repeats_then_times_out() {
	let mut connection = dial(None, &Config::default());
	let first = transmit(&mut connection, START).expect("the call starts at once");
	for tenths in 1..30 {
		let at = START.saturating_add(Duration::from_millis(100) * tenths);
		assert_eq!(connection.poll_timeout(), Some(at));
		connection.handle_timeout(at);
		assert_eq!(transmit(&mut connection, at).as_ref(), Some(&first));
		assert_eq!(transmit(&mut connection, at), None);
		assert_eq!(connection.poll_event(), None);
	}
	let end = START.saturating_add(Duration::from_secs(3));
	assert_eq!(connection.poll_timeout(), Some(end));
	connection.handle_timeout(end);
	assert_eq!(transmit(&mut connection, end), None);
	assert_eq!(connection.poll_event(), Some(Event::Closed(Reason::Timeout)));
	assert_eq!((connection.poll_event(), connection.poll_timeout()), (None, None));
}

#[test]
fn an_abort_tells_the_peer_before_it_is_over() {
	let mut open = Open::new();
	let connection = &mut open.connection;
	connection.send(START, START, Bytes::from_static(b"dropped")).unwrap();
	connection.abort(START);
	assert_eq!(connection.poll_event(), None, "the SHUTDOWN has yet to leave");
	assert_eq!(connection.poll_timeout(), Some(START));
	assert!(is_shutdown(&transmit(connection, START).unwrap()));
	assert_eq!(transmit(connection, START), None);
	assert_eq!(connection.poll_event(), Some(Event::Closed(Reason::Aborted)));
}

#[test]
fn a_lost_socket_sends_nothing_more() {
	let mut open = Open::new();
	let connection = &mut open.connection;
	connection.abort(START);
	connection.disconnect(START);
	assert_eq!(transmit(connection, START), None);
	assert_eq!(connection.poll_event(), Some(Event::Closed(Reason::Aborted)));
}

/// The peer may miss the one SHUTDOWN a close sends and keep streaming, or the application stop
/// reading.
#[test]
fn a_close_ends_though_the_peer_streams_on() {
	for reads in [true, false] {
		let mut open = Open::new();
		open.connection.close(START);
		let mut closed = None;
		for millis in (0..2_000).step_by(10) {
			let now = START.saturating_add(Duration::from_millis(millis));
			// Nothing the caller sends arrives.
			while transmit(&mut open.connection, now).is_some() {}
			let peer = open.peer.connected().unwrap();
			peer.send(now, now, Bytes::from_static(b"media")).unwrap();
			let mut out = Vec::new();
			open.peer.drive(now, &mut out);
			for datagram in out {
				open.connection
					.handle(now, Received::new(LISTENER.into(), None, &datagram[..]));
			}
			open.connection.handle_timeout(now);
			while reads && open.connection.poll_recv(now).is_some() {}
			if let Some(event) = open.connection.poll_event() {
				closed = Some((millis, event));
				break;
			}
		}
		let (millis, event) = closed.expect("the close ends");
		assert_eq!(event, Event::Closed(Reason::Local));
		// Twice the peer's latency to deliver, twice ours to release, and the step past them.
		assert!(millis <= 490, "closed after {millis} ms");
	}
}

#[test]
fn live_slots_fit_a_shallow_queue() {
	// #448: six full payloads per 25 ms live slot. The link runs at
	// 1.5x the input rate and tail drops above 50 ms of service, like
	// the bloated srt_gateway benchmark. Charge IP and UDP headers too.
	const RATE: usize = 6 * 1316 * 40 * 3 / 2;
	let mut open = Open::new();
	let mut buf = Vec::new();
	let mut queued = 0usize;
	for slot in 0..40 {
		let now = START.saturating_add(Duration::from_millis(25 * slot));
		queued = queued.saturating_sub(RATE / 40);
		for _ in 0..6 {
			open.connection.send(now, now, vec![7; 1316].into()).unwrap();
		}
		// No initial timeout or extra driver turn, even for the first slot.
		let tx = open.connection.poll_transmit(now, 0, usize::MAX, &mut buf).unwrap();
		assert_eq!(tx.segment_size, Some(1332));
		assert_eq!(buf.len(), 6 * 1332);
		queued += buf.len() + 6 * 28;
		assert!(queued <= RATE / 20, "tail drop at slot {slot}");
		let mut out = Vec::new();
		for data in buf.chunks(1332) {
			open.peer.handle(now, data, &mut out);
		}
		open.peer.drive(now, &mut out);
		for ack in out {
			open.connection
				.handle(now, Received::new(LISTENER.into(), None, &ack[..]));
		}
		open.settle(now);
	}
	assert_eq!(open.connection.stats(START).tx_unique_data, 240);
	assert_eq!(open.connection.stats(START).tx_retransmit_data, 0);
}

#[test]
fn a_late_driver_cannot_bank_unbounded_credit() {
	let mut c = Open::new().connection;
	let mut buf = Vec::new();
	for len in [1316; 100].into_iter().chain([10]) {
		c.send(START, START, vec![7; len].into()).unwrap();
	}
	for slot in 0..17 {
		let now = START.saturating_add(Duration::from_micros(60 * slot));
		c.handle_timeout(now);
		let tx = c.poll_transmit(now, 0, usize::MAX, &mut buf).unwrap();
		assert_eq!(tx.segment_size, Some(1332));
		assert_eq!(buf.len(), if slot < 16 { 6 * 1332 } else { 4 * 1332 + 26 });
		assert!(buf.len() <= MAX_TRANSMIT);
		assert_eq!(c.poll_transmit(now, 0, usize::MAX, &mut buf), None);
		if slot < 16 {
			let refill = if slot == 15 { 50 } else { 60 };
			assert_eq!(
				c.poll_timeout(),
				Some(now.saturating_add(Duration::from_micros(refill)))
			);
		}
	}
	assert_eq!(c.stats(START).tx_unique_data, 101);
}

#[test]
fn joined_repairs_share_one_budget() {
	let mut open = Open::new();
	for _ in 0..8 {
		open.connection.send(START, START, vec![7; 1_316].into()).unwrap();
	}
	let at = |millis| START.saturating_add(Duration::from_millis(millis));
	let mut sent = Vec::new();
	for now in (0..10).map(at) {
		open.connection.handle_timeout(now);
		sent.extend(std::iter::from_fn(|| transmit(&mut open.connection, now)));
	}
	assert_eq!(sent.len(), 8);
	// Only the last arrives, so the peer asks for the rest.
	let mut out = Vec::new();
	open.peer.handle(at(10), &sent[7], &mut out);
	open.peer.drive(at(10), &mut out);
	for datagram in out {
		open.connection
			.handle(at(10), Received::new(LISTENER.into(), None, &datagram[..]));
	}
	open.connection.handle_timeout(at(10));
	// By now the driver owes several.
	open.connection.handle_timeout(at(15));
	let mut buf = Vec::new();
	let sent = open
		.connection
		.poll_transmit(at(15), 3 * 1_316 + 1, usize::MAX, &mut buf)
		.unwrap();
	assert_eq!(sent.retransmitted, 3 * 1_316);
	assert_eq!(open.connection.poll_transmit(at(15), 1, usize::MAX, &mut buf), None);
	// Refill without advancing time. As with the first batch, lose these
	// repairs to exercise recovery from subsequent peer feedback as well.
	let rest = open
		.connection
		.poll_transmit(at(15), u64::MAX, usize::MAX, &mut buf)
		.unwrap();
	assert_eq!(rest.retransmitted, 3 * 1_316);
	// The seventh repair needs another pacing token.
	let next = open.connection.poll_timeout().unwrap();
	assert!(next > at(15) && next < at(16));
	let last = open
		.connection
		.poll_transmit(next, u64::MAX, usize::MAX, &mut buf)
		.unwrap();
	assert_eq!(last.retransmitted, 1_316);
	for now in (20..60).map(at) {
		open.settle(now);
	}
	let peer = open.peer.connected().unwrap();
	assert_eq!(peer.stats(at(60)).rx_unique_data, 8);
}

#[test]
fn replies_leave_from_the_address_the_peer_reached() {
	let [any, first, second]: [IpAddr; 3] = ["0.0.0.0", "192.0.2.1", "192.0.2.2"].map(|ip| ip.parse().unwrap());
	let mut connection = dial(Some(any), &Config::default());
	let mut buf = Vec::new();
	let sent = connection.poll_transmit(START, 0, 1, &mut buf).unwrap();
	assert_eq!(sent.local, None, "the socket chooses");

	let mut peer = Peer::listening(START, &Config::default(), &mut StdRng::seed_from_u64(2));
	let mut answer = |datagram: &[u8]| {
		let mut out = Vec::new();
		peer.handle(START, datagram, &mut out);
		out.remove(0)
	};
	let induction = answer(&buf);
	connection.handle(START, Received::new(LISTENER.into(), Some(first), &induction[..]));
	let sent = connection.poll_transmit(START, 0, 1, &mut buf).unwrap();
	assert_eq!(sent.local, Some(first));

	let conclusion = answer(&buf);
	// Neither a stranger's datagram nor one for another connection moves it.
	connection.handle(START, Received::new(CALLER.into(), Some(second), &conclusion[..]));
	let mut elsewhere = conclusion.clone();
	elsewhere[12] ^= 1;
	connection.handle(START, Received::new(LISTENER.into(), Some(second), &elsewhere[..]));
	connection.handle(START, Received::new(LISTENER.into(), None, &conclusion[..]));
	assert!(matches!(connection.poll_event(), Some(Event::Connected(_))));
	connection.send(START, START, Bytes::from_static(b"media")).unwrap();
	let now = START.saturating_add(Duration::from_millis(10));
	connection.handle_timeout(now);
	assert_eq!(
		connection.poll_transmit(now, 0, 1, &mut buf).unwrap().local,
		Some(first)
	);

	connection.handle(now, Received::new(LISTENER.into(), Some(second), &conclusion[..]));
	connection.abort(now);
	assert_eq!(
		connection.poll_transmit(now, 0, 1, &mut buf).unwrap().local,
		Some(second)
	);
}

#[test]
fn a_clock_that_steps_back_stands_still() {
	let mut open = Open::new();
	let later = START.saturating_add(Duration::from_secs(1));
	open.settle(later);
	open.connection.handle_timeout(START);
	open.connection
		.send(START, START, Bytes::from_static(b"media"))
		.unwrap();
	assert!(open.connection.poll_timeout().unwrap() >= later);
	assert_eq!(open.connection.stats(START), open.connection.stats(later));
}

#[test]
fn malformed_datagrams_are_counted_once_open() {
	let mut connection = dial(None, &Config::default());
	connection.handle(START, Received::new(LISTENER.into(), None, &b"junk"[..]));
	assert_eq!(connection.stats(START), SocketStatistics::default());
	let mut open = Open::new();
	open.connection
		.handle(START, Received::new(LISTENER.into(), None, &b"junk"[..]));
	assert_eq!(open.connection.stats(START).rx_parse_errors, 1);
}

#[test]
fn a_config_holds_only_values_the_handshake_carries() {
	let config = Config::default;
	let past = Duration::from_millis(65_536);
	assert_eq!(config().with_latency(past), Err(ConfigError::Latency(past)));
	assert_eq!(config().with_peer_latency(past), Err(ConfigError::Latency(past)));
	assert_eq!(
		config().with_idle_timeout(Duration::ZERO),
		Err(ConfigError::IdleTimeout)
	);
	for payload in [0, 1_457] {
		assert_eq!(
			config().with_max_payload(payload),
			Err(ConfigError::MaxPayload(payload))
		);
	}
	for buffer in [46_591, 38_400_001] {
		assert_eq!(config().with_buffer(buffer), Err(ConfigError::Buffer(buffer)));
	}
	let longest = Duration::from_millis(65_535);
	for (latency, payload, buffer) in [(Duration::ZERO, 1, 46_592), (longest, 1_456, 38_400_000)] {
		config()
			.with_latency(latency)
			.and_then(|config| config.with_peer_latency(latency))
			.and_then(|config| config.with_max_payload(payload))
			.and_then(|config| config.with_buffer(buffer))
			.unwrap();
	}
}

/// Reproduce #435 with 20 ms each way, one packet every 4 ms and a 1 ms driver.
#[test]
fn vanished_peer_egress() {
	use std::collections::VecDeque;
	let mut peer = Peer::listening(START, &Config::default(), &mut StdRng::seed_from_u64(2));
	let mut connection = dial(None, &Config::default());
	let mut forward = VecDeque::<(u64, Vec<u8>)>::new();
	let mut back = VecDeque::<(u64, Vec<u8>)>::new();
	let mut bytes = [0; 5];
	let payload = Bytes::from(vec![7; 1316]);
	for ms in 0..15_000 {
		let now = START.saturating_add(Duration::from_millis(ms));
		if ms < 10_000 {
			let mut feedback = Vec::new();
			while forward.front().is_some_and(|(at, _)| *at <= ms) {
				peer.handle(now, &forward.pop_front().unwrap().1, &mut feedback);
			}
			peer.drive(now, &mut feedback);
			back.extend(feedback.into_iter().map(|d| (ms + 20, d)));
		}
		while back.front().is_some_and(|(at, _)| *at <= ms) {
			let (_, datagram) = back.pop_front().unwrap();
			connection.handle(now, Received::new(LISTENER.into(), None, &datagram[..]));
		}
		if ms >= 100 && ms % 4 == 0 {
			connection.send(now, now, payload.clone()).unwrap();
		}
		connection.handle_timeout(now);
		while let Some(datagram) = transmit(&mut connection, now) {
			if ms < 10_000 {
				forward.push_back((ms + 20, datagram));
			} else {
				bytes[(ms / 1000 - 10) as usize] += datagram.len();
			}
		}
	}
	// Two early timeouts, one probe and the two ACK2s for feedback in flight.
	assert!((250 * 1332..=253 * 1332 + 40).contains(&bytes[0]), "{bytes:?}");
	assert!(
		bytes[1..].iter().all(|n| (250 * 1332..=251 * 1332).contains(n)),
		"{bytes:?}"
	);
}

proptest! {
	/// A full burst goes missing. Vary both driver limits on each poll,
	/// including when a larger repair must start a new GSO send.
	#[test]
	fn a_refill_drains_each_missing_packet_once_without_waiting(
		sizes in uniform6(1usize..=1316),
		limits in uniform6((prop_oneof![Just(0u64), 1u64..=2632], 0usize..=7)),
	) {
		use crate::packet::{ControlPacket, ControlTypes, TimeStamp};
		let mut c = Open::new().connection;
		let mut buf = Vec::new();
		for (index, size) in sizes.into_iter().enumerate() {
			c.send(START, START, vec![index as u8; size].into()).unwrap();
		}
		while c.poll_transmit(START, 0, 1, &mut buf).is_some() {}
		assert_eq!(c.stats(START).tx_unique_data, 6);
		let settings = c.engine().settings();
		let first = settings.init_seq_num;
		buf.clear();
		ControlPacket {
			dest_sockid: settings.local_sockid,
			timestamp: TimeStamp::MIN,
			control_type: ControlTypes::Nak((first..first + 6).into()),
		}
		.serialize(&mut buf);
		let now = START.saturating_add(Duration::from_millis(1));
		c.handle(now, Received::new(LISTENER.into(), None, &buf[..]));
		// The entire burst is paced by now. Each poll must start with the
		// next loss if its payload fits, even after a smaller budget failed.
		let mut next = 0;
		for (budget, max) in limits.into_iter().chain([(u64::MAX, 1); 6]) {
			let tx = c.poll_transmit(now, budget, max, &mut buf);
			assert_eq!(tx.is_some(), next < sizes.len() && sizes[next] as u64 <= budget);
			let Some(tx) = tx else {
				assert!(c.poll_timeout().unwrap() >= START.saturating_add(Duration::from_millis(20)));
				continue;
			};
			let mut charged = 0;
			let chunks = buf.chunks(tx.segment_size.unwrap_or(buf.len()));
			assert!(chunks.len() <= max.max(1));
			for mut chunk in chunks {
				let Packet::Data(d) = Packet::parse(&mut chunk, false).unwrap() else {
					panic!("expected a repair")
				};
				assert_eq!((d.retransmitted, d.seq_number), (true, first + next as u32));
				assert_eq!(d.payload, vec![next as u8; sizes[next]]);
				next += 1;
				charged += d.payload.len() as u64;
			}
			assert_eq!(tx.retransmitted, charged);
			assert!(charged <= budget);
			c.assert_bounded();
		}
		assert_eq!(next, sizes.len());
		assert_eq!(c.poll_transmit(now, u64::MAX, 1, &mut buf), None);
		assert_eq!(c.stats(now).tx_retransmit_data, 6);
	}
}

#[test]
fn a_busy_sender_recovers_a_coarse_timer_tick() {
	let mut c = Open::new().connection;
	for _ in 0..1_000 {
		c.send(START, START, vec![7; 1316].into()).unwrap();
	}
	let mut buf = Vec::new();
	let mut drain = |ms| {
		let now = START.saturating_add(Duration::from_millis(ms));
		let mut count = 0;
		while let Some(tx) = c.poll_transmit(now, 0, usize::MAX, &mut buf) {
			assert!(buf.len() <= MAX_TRANSMIT);
			count += buf.chunks(tx.segment_size.unwrap_or(buf.len())).len();
		}
		count
	};
	assert_eq!(drain(0), 6);
	assert_eq!(drain(1), 100);
	assert_eq!(drain(5), 400);
	assert_eq!(drain(15), 400, "catch up at most one 250 Hz tick");
	assert_eq!(drain(15), 0);
}
