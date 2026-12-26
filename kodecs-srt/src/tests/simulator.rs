//! A sender and a receiver joined by a simulated network.

use std::{cmp::Reverse, collections::BinaryHeap, net::SocketAddr, time::Duration};

use bytes::Bytes;
use rand::{RngExt, SeedableRng, rngs::StdRng};

use super::peer::{parse, transmit};
use crate::{
	Connection, Event, Instant, Received,
	connection::{ConnectionSettings, Opened},
	options::{PacketCount, PacketSize},
	packet::{Packet, SeqNumber, SocketId},
	protocol::{handshake::Handshake, time::TimeBase},
	settings::CipherSettings,
};

pub(super) const SENDER: ([u8; 4], u16) = ([127, 0, 0, 1], 2000);
pub(super) const RECEIVER: ([u8; 4], u16) = ([127, 0, 0, 1], 2001);

#[derive(Clone, Copy)]
pub(super) struct Normal<T> {
	mean: T,
	std_dev: T,
}

impl Normal<f64> {
	pub(super) fn new(mean: f64, std_dev: f64) -> Option<Self> {
		(std_dev >= 0.0).then_some(Self { mean, std_dev })
	}
	pub(super) fn mean(self) -> f64 {
		self.mean
	}
	pub(super) fn sample(self, rng: &mut StdRng) -> f64 {
		if self.std_dev == 0.0 {
			return self.mean;
		}
		let u1 = rng.random::<f64>().max(f64::MIN_POSITIVE);
		let u2 = rng.random::<f64>();
		self.mean + self.std_dev * (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
	}
}

/// The largest datagram, IP and UDP headers included, any packet may take: libsrt's default
/// and largest MSS.
const MSS: usize = 1500;

/// The end of a connection a datagram goes to.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum To {
	Sender,
	Receiver,
}

/// The packet in `datagram`, which must fit the MSS (a NAK's loss list included) and serialize back
/// as the same bytes.
pub(super) fn wire(datagram: &[u8]) -> Packet {
	let packet = parse(datagram);
	assert!(
		packet.wire_size() <= MSS,
		"{} bytes overflow the MSS: {packet:?}",
		packet.wire_size()
	);
	let mut bytes = Vec::new();
	packet.serialize(&mut bytes);
	assert_eq!(bytes, datagram, "the packet changed crossing the wire");
	packet
}

/// A link that loses packets in bursts, as a two-state Gilbert-Elliott channel does, delays
/// each by its own draw so a later one can overtake an earlier one, and duplicates some.
pub(super) struct Link {
	/// One-way delay in seconds; its spread reorders packets.
	pub(super) delay: Normal<f64>,
	/// Loss probability in the good state and in the bad (burst) state.
	pub(super) loss: (f64, f64),
	/// Probability per packet of entering, and of leaving, the bad state.
	pub(super) burst: (f64, f64),
	/// Probability a delivered packet arrives twice.
	pub(super) duplicate: f64,
	pub(super) bad: bool,
}

impl Link {
	/// A link that delivers everything after a fixed `delay`.
	pub(super) fn clean(delay: Duration) -> Self {
		Self::lossy(delay, Duration::ZERO, 0.0)
	}

	/// A link that loses packets independently, and delays the rest by `delay` with this `spread`.
	pub(super) fn lossy(delay: Duration, spread: Duration, loss: f64) -> Self {
		Self {
			delay: Normal::new(delay.as_secs_f64(), spread.as_secs_f64()).unwrap(),
			loss: (loss, loss),
			burst: (0.0, 1.0),
			duplicate: 0.0,
			bad: false,
		}
	}

	/// How long a packet takes, on average.
	pub(super) fn mean_delay(&self) -> Duration {
		Duration::from_secs_f64(self.delay.mean())
	}

	/// When each copy of a packet sent at `now` arrives: none if lost, two if duplicated.
	fn transmit(&mut self, rng: &mut StdRng, now: Instant) -> Vec<Instant> {
		let (enter, leave) = self.burst;
		self.bad = if self.bad {
			!rng.random_bool(leave)
		} else {
			rng.random_bool(enter)
		};
		let loss = if self.bad { self.loss.1 } else { self.loss.0 };
		if rng.random_bool(loss) {
			return Vec::new();
		}
		let copies = if rng.random_bool(self.duplicate) { 2 } else { 1 };
		(0..copies)
			.map(|_| now.saturating_add(Duration::from_secs_f64(self.delay.sample(rng).abs())))
			.collect()
	}
}

/// A datagram in flight, ordered by arrival and then by when it was sent.
#[derive(Eq, Ord, PartialEq, PartialOrd)]
struct Flight {
	at: Instant,
	order: u64,
	to: To,
	datagram: Vec<u8>,
}

/// The datagrams crossing a [`Link`].
pub(super) struct Network {
	link: Link,
	rng: StdRng,
	sent: u64,
	flights: BinaryHeap<Reverse<Flight>>,
}

impl Network {
	pub(super) fn new(link: Link, seed: u64) -> Self {
		Self {
			link,
			rng: StdRng::seed_from_u64(seed),
			sent: 0,
			flights: BinaryHeap::new(),
		}
	}

	/// Send `datagram` at `now`. Returns whether it will arrive.
	pub(super) fn send(&mut self, now: Instant, to: To, datagram: &[u8]) -> bool {
		let arrivals = self.link.transmit(&mut self.rng, now);
		for at in &arrivals {
			self.sent += 1;
			self.flights.push(Reverse(Flight {
				at: *at,
				order: self.sent,
				to,
				datagram: datagram.to_vec(),
			}));
		}
		!arrivals.is_empty()
	}

	/// The next datagram that arrived by `now`.
	pub(super) fn receive(&mut self, now: Instant) -> Option<(To, Vec<u8>)> {
		if self.next_arrival()? > now {
			return None;
		}
		self.flights.pop().map(|Reverse(flight)| (flight.to, flight.datagram))
	}

	pub(super) fn next_arrival(&self) -> Option<Instant> {
		self.flights.peek().map(|Reverse(flight)| flight.at)
	}
}

/// What a plaintext connection to `remote` that opened at `start` settled on when a handshake takes
/// `delay` to arrive, and libsrt's defaults for the rest.
pub(super) fn settings(
	start: Instant,
	delay: Duration,
	remote: SocketAddr,
	local: SocketId,
	peer: SocketId,
) -> ConnectionSettings {
	ConnectionSettings {
		remote,
		remote_sockid: peer,
		local_sockid: local,
		peer_last_seen: start,
		peer_too_late_packet_drop: true,
		socket_start_time: start,
		peer_clock: TimeBase::new(start.saturating_add(delay)),
		rtt: Duration::ZERO,
		init_seq_num: SeqNumber::new_truncate(91_234),
		max_payload_size: PacketSize(1316),
		max_recv_payload_size: PacketSize(1456),
		max_flow_size: PacketCount(8192),
		send_tsbpd_latency: Duration::from_millis(120),
		recv_tsbpd_latency: Duration::from_millis(120),
		recv_buffer_size: PacketCount(8192),
		send_buffer_size: PacketCount(8192),
		peer_idle_timeout: Duration::from_secs(5),
		too_late_packet_drop: true,
	}
}

/// A connection open under `settings`.
pub(super) fn open(settings: ConnectionSettings, cipher: Option<CipherSettings>) -> Connection {
	let mut connection = Connection::opened(
		settings.socket_start_time,
		None,
		Opened {
			settings,
			cipher,
			handshake: Handshake::Connector,
		},
	);
	assert!(matches!(connection.poll_event(), Some(Event::Connected(_))));
	connection
}

/// A sender and a receiver that both opened at `start`.
pub(super) struct Simulation {
	pub(super) start: Instant,
	pub(super) sender: Connection,
	pub(super) receiver: Connection,
	network: Network,
	/// The wire bytes of the data packets sent again.
	pub(super) retransmitted_bytes: u64,
}

impl Simulation {
	pub(super) fn new(start: Instant, latency: Duration, recv_buffer_size: PacketCount, link: Link, seed: u64) -> Self {
		let delay = link.mean_delay();
		let settings = |remote, local, peer| ConnectionSettings {
			send_tsbpd_latency: latency,
			recv_tsbpd_latency: latency,
			..settings(start, delay, remote, local, peer)
		};
		let (sender, receiver) = (SocketId(1234), SocketId(5678));
		Self {
			start,
			sender: open(settings(RECEIVER.into(), sender, receiver), None),
			receiver: open(
				ConnectionSettings {
					recv_buffer_size,
					..settings(SENDER.into(), receiver, sender)
				},
				None,
			),
			network: Network::new(link, seed),
			retransmitted_bytes: 0,
		}
	}

	/// Send the numbers from 1 to `count`, one every `pace`, then close, until both ends are over.
	/// `released` gets the time of each number the receiver releases, its source time, and the number.
	/// Returns how often either end woke.
	pub(super) fn run(&mut self, count: u32, pace: Duration, mut released: impl FnMut(Instant, Instant, u32)) -> u64 {
		let mut now = self.start;
		let mut wakes = 0;
		// Wakes in a row that made no progress, which a connection that spins repeats forever.
		let mut idle = 0;
		let mut sent = 0;
		let mut over_ends = [false; 2];
		loop {
			let next_send = self.start.saturating_add(pace * (sent + 1));
			if next_send <= now && sent <= count {
				sent += 1;
				if sent <= count {
					let payload = Bytes::from(sent.to_string());
					self.sender.send(now, next_send, payload).unwrap();
				} else {
					self.sender.close(now);
				}
			}
			while let Some((to, datagram)) = self.network.receive(now) {
				let (connection, from) = match to {
					To::Sender => (&mut self.sender, RECEIVER),
					To::Receiver => (&mut self.receiver, SENDER),
				};
				connection.handle(now, Received::new(from.into(), None, &datagram[..]));
			}
			let ends = [(&mut self.sender, To::Receiver), (&mut self.receiver, To::Sender)];
			for ((connection, to), over) in ends.into_iter().zip(&mut over_ends) {
				connection.handle_timeout(now);
				while let Some((at, payload)) = connection.poll_recv(now) {
					assert_eq!(to, To::Sender, "the sender gets no media");
					let number = std::str::from_utf8(&payload).unwrap().parse().unwrap();
					released(now, at, number);
				}
				while let Some(datagram) = transmit(connection, now) {
					if let Packet::Data(data) = wire(&datagram)
						&& data.retransmitted
					{
						self.retransmitted_bytes += data.wire_size() as u64;
					}
					self.network.send(now, to, &datagram);
				}
				*over |= matches!(connection.poll_event(), Some(Event::Closed(_)));
			}
			if over_ends == [true; 2] {
				return wakes;
			}
			let next = [
				self.sender.poll_timeout(),
				self.receiver.poll_timeout(),
				self.network.next_arrival(),
				(sent <= count).then(|| self.start.saturating_add(pace * (sent + 1))),
			];
			let next = next.into_iter().flatten().min().expect("an end is open").max(now);
			idle = if next == now { idle + 1 } else { 0 };
			assert!(idle < 1000, "woke at {now:?} without progress");
			wakes += 1;
			now = next;
		}
	}
}
