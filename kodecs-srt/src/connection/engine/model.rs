//! Replays every bounded history of a real caller and listener [`Engine`] pair,
//! opened by a real encrypted handshake: media sent, datagrams in each direction delivered,
//! lost, duplicated, or reordered, coarse timer ticks, and either side ending its stream.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};

use klaw::{Disabled, History};
use rand::{SeedableRng, rngs::StdRng};

use crate::{
	connection::Config,
	options::{Encryption, KeySize, PacketCount},
	protocol::pending_connection::{
		connect::{ConclusionStep, Connect, InductionStep},
		listen::{Listen, ListenPacketOutcome, induction_response},
	},
	rng::Rng,
	settings::ConnInitSettings,
};

use super::*;

const CALLER: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 8765);
const LISTENER: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 2000);
const LATENCY: Duration = Duration::from_millis(20);
/// Coarser than the latency, so a tick can release what arrived a tick before.
const TICK: Duration = Duration::from_millis(25);
/// Every history this long, about 70,000 of them, takes half a second unoptimized; the
/// longest witness takes six events.
const DEPTH: usize = 7;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
	Caller,
	Listener,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	/// The caller's application sends the next message.
	Send,
	/// That side's application ends its data stream.
	Close(Side),
	/// The oldest datagram that side sent arrives.
	Deliver(Side),
	/// The oldest datagram that side sent arrives, and a copy stays in flight.
	Duplicate(Side),
	/// The oldest datagram that side sent is lost.
	Lose(Side),
	/// The two oldest datagrams that side sent swap places.
	Swap(Side),
	/// [`TICK`] passes and both sides' timers run.
	Tick,
}

/// The settings both sides start from: tiny buffers, and keys refreshed every two packets.
fn settings(encryption: Option<Encryption>) -> ConnInitSettings {
	ConnInitSettings {
		send_buffer_size: PacketCount(2),
		recv_buffer_size: PacketCount(4),
		..Config::default()
			.with_latency(LATENCY)
			.and_then(|config| config.with_peer_latency(LATENCY))
			.unwrap()
			.with_key_refresh(2, 1)
			.settings(encryption)
	}
}

fn encryption(direction: MediaDirection) -> Option<Encryption> {
	Some(Encryption {
		direction,
		key_size: KeySize::AES128,
		passphrase: "model passphrase".to_string().try_into().unwrap(),
	})
}

/// Run a real caller's handshake against a real listener's over a lossless network.
fn handshake() -> Link {
	let now = Instant::ZERO;
	let rng = &mut StdRng::seed_from_u64(2);
	let connect = Connect::new(
		LISTENER,
		CALLER.ip(),
		settings(encryption(MediaDirection::Send)),
		None,
		rng,
	);
	let (connect, induction) = connect.start();
	let Packet::Control(ControlPacket {
		timestamp,
		control_type: ControlTypes::Handshake(induction),
		..
	}) = induction
	else {
		panic!("a call starts with a handshake");
	};
	let cookie = 7;
	let answer = induction_response(&settings(None), SocketId(1), timestamp, induction, cookie);
	let InductionStep::Concluding(connect, conclusion) = connect.handle_packet(answer, LISTENER, now) else {
		panic!("the induction concludes");
	};
	let listen = Listen::concluding(settings(None), SocketId(3), Rng::from_source(rng), CALLER, cookie);
	let ListenPacketOutcome::RequestAccess(listen, _) = listen.handle_packet(now, conclusion) else {
		panic!("the caller asks");
	};
	let listener = listen.accept(encryption(MediaDirection::Receive)).unwrap();
	let Handshake::Listener { response, .. } = &listener.handshake else {
		panic!("a listener answers");
	};
	let answer = Packet::Control(ControlPacket {
		timestamp: TimeStamp::MIN,
		dest_sockid: listener.settings.remote_sockid,
		control_type: response.as_ref().clone(),
	});
	let Ok(ConclusionStep::Connected(caller)) = connect.handle_packet(answer, LISTENER, now) else {
		panic!("the caller connects");
	};
	Link { caller, listener }
}

/// One side, as a driver runs it.
struct Peer {
	engine: Engine,
	/// Datagrams it sent, oldest first, not yet arrived or lost.
	flight: VecDeque<Packet>,
	/// Whether it is over, with nothing left to send.
	closed: bool,
	data_closed: bool,
	/// The messages it released, in order.
	released: Vec<u8>,
}

impl Peer {
	/// A side of the handshake, which every replay starts from.
	fn new(opened: &Opened) -> Self {
		Self {
			engine: Engine::new(Opened {
				settings: opened.settings.clone(),
				cipher: opened.cipher.clone(),
				handshake: opened.handshake.clone(),
			}),
			flight: VecDeque::new(),
			closed: false,
			data_closed: false,
			released: Vec::new(),
		}
	}

	/// Make `call`, then send and release everything the engine has at `now`. Returns the rule it
	/// broke.
	fn drive(&mut self, now: Instant, call: impl FnOnce(&mut Engine)) -> Result<(), &'static str> {
		call(&mut self.engine);
		loop {
			let mut idle = true;
			self.engine.run_timers(now);
			while let Some(packet) = self.engine.offer_packets(now, |_| Offer::Take) {
				idle = false;
				self.flight.push_back(packet);
			}
			while let Some((_, payload)) = self.engine.next_data(now) {
				idle = false;
				// Every send writes eight copies of its ordinal, so anything else was assembled
				// from the wrong bytes.
				let [ordinal, rest @ ..] = &payload[..] else {
					return Err("MessageIntact");
				};
				if rest.len() != 7 || rest.iter().any(|byte| byte != ordinal) {
					return Err("MessageIntact");
				}
				self.released.push(*ordinal);
			}
			// A closed connection stays closed, however its driver prods it.
			if self.closed && !(idle && !self.engine.is_open()) {
				return Err("CloseIsFinal");
			}
			if idle {
				self.closed = !self.engine.is_open();
				return Ok(());
			}
		}
	}
}

/// A replayed history.
struct Run {
	now: Instant,
	caller: Peer,
	listener: Peer,
	/// The messages the caller's application sent.
	sent: u8,
	/// The media the listener received, by sequence number.
	arrived: Vec<SeqNumber>,
	/// Media lost before any copy of it arrived, by sequence number.
	lost: Vec<SeqNumber>,
	/// Whether the caller retransmitted lost media to the listener.
	repaired: bool,
	/// Whether the listener's answer to a key refresh reached the caller.
	refresh_answered: bool,
	/// The first rule a step broke.
	broken: Option<&'static str>,
}

impl Run {
	fn peer(&mut self, side: Side) -> &mut Peer {
		match side {
			Side::Caller => &mut self.caller,
			Side::Listener => &mut self.listener,
		}
	}

	fn step(&mut self, event: Event) -> Result<Result<(), &'static str>, Disabled> {
		let now = self.now;
		Ok(match event {
			Event::Send if !self.caller.data_closed && !self.caller.closed => {
				let message = Bytes::copy_from_slice(&[self.sent; 8]);
				self.sent += 1;
				self.caller.drive(now, |engine| engine.send(now, now, message))
			}
			Event::Close(side) if !self.peer(side).data_closed && !self.peer(side).closed => {
				let peer = self.peer(side);
				peer.data_closed = true;
				peer.drive(now, |engine| engine.close(now))
			}
			Event::Deliver(from) | Event::Duplicate(from) | Event::Lose(from) if !self.peer(from).flight.is_empty() => {
				let flight = &mut self.peer(from).flight;
				let packet = match event {
					Event::Duplicate(_) => flight[0].clone(),
					_ => flight.pop_front().expect("in flight"),
				};
				if let Packet::Data(data) = &packet {
					match event {
						Event::Lose(_) if !self.arrived.contains(&data.seq_number) => self.lost.push(data.seq_number),
						Event::Lose(_) => {}
						_ => {
							self.repaired |= self.lost.contains(&data.seq_number);
							self.arrived.push(data.seq_number);
						}
					}
				}
				if let Event::Lose(_) = event {
					return Ok(Ok(()));
				}
				self.refresh_answered |= matches!(
					packet.control().map(|c| &c.control_type),
					Some(ControlTypes::Srt(SrtControlPacket::KeyRefreshResponse(_)))
				);
				let (to, source) = match from {
					Side::Caller => (Side::Listener, CALLER),
					Side::Listener => (Side::Caller, LISTENER),
				};
				self.peer(to)
					.drive(now, |engine| engine.handle(now, Ok(packet), source))
			}
			Event::Swap(side) if self.peer(side).flight.len() >= 2 => {
				self.peer(side).flight.swap(0, 1);
				Ok(())
			}
			Event::Tick => {
				self.now = now.saturating_add(TICK);
				let now = self.now;
				self.caller.drive(now, |_| {}).and(self.listener.drive(now, |_| {}))
			}
			_ => return Err(Disabled),
		})
	}

	/// Apply `event`, recording a broken rule or a panic.
	fn apply(&mut self, event: Event) -> Result<(), Disabled> {
		let stepped = catch_unwind(AssertUnwindSafe(|| self.step(event)));
		let rule = match stepped {
			Ok(stepped) => stepped?.err(),
			Err(_) => Some("NoPanic"),
		};
		if let Some(rule) = rule {
			self.broken.get_or_insert(rule);
		}
		Ok(())
	}
}

/// What both handshakes produced, from which each replay opens its own pair.
struct Link {
	caller: Opened,
	listener: Opened,
}

impl History for Link {
	type Event = Event;
	type Observation = Run;

	fn events(&self, _: &[Event], _: &Self::Observation, out: &mut Vec<Event>) {
		out.push(Event::Send);
		for side in [Side::Caller, Side::Listener] {
			out.extend([
				Event::Close(side),
				Event::Deliver(side),
				Event::Duplicate(side),
				Event::Lose(side),
				Event::Swap(side),
			]);
		}
		out.push(Event::Tick);
	}

	fn replay(&self, history: &[Event]) -> Result<Run, Disabled> {
		let mut run = Run {
			now: Instant::ZERO,
			caller: Peer::new(&self.caller),
			listener: Peer::new(&self.listener),
			sent: 0,
			arrived: Vec::new(),
			lost: Vec::new(),
			repaired: false,
			refresh_answered: false,
			broken: None,
		};
		for event in history {
			// Once a rule breaks, the rest of the history only extends a reported failure.
			if run.broken.is_some() {
				break;
			}
			run.apply(*event)?;
		}
		Ok(run)
	}

	fn invariant(&self, run: &Run) -> Result<(), &'static str> {
		if let Some(rule) = run.broken {
			return Err(rule);
		}
		// klaw checks every accepted prefix, so this sees the buffers after each event.
		let bounded = catch_unwind(AssertUnwindSafe(|| {
			run.caller.engine.assert_bounded();
			run.listener.engine.assert_bounded();
		}));
		if bounded.is_err() {
			return Err("Bounded");
		}
		// What the listener releases is what the caller sent, each message once and in order.
		if !run.listener.released.windows(2).all(|pair| pair[0] < pair[1])
			|| run.listener.released.last().is_some_and(|last| *last >= run.sent)
		{
			return Err("ReleasesInOrder");
		}
		// Media is encrypted in the caller's direction only.
		if !run.caller.released.is_empty() {
			return Err("CallerReleasesNothing");
		}
		Ok(())
	}

	fn quiet(&self, _: &Run) -> Result<(), &'static str> {
		// Time can always pass.
		Err("TickAlwaysEnabled")
	}
}

/// Every bounded history keeps both buffers bounded, panics nowhere, releases the caller's
/// messages once each and in order, and leaves a closed connection closed.
#[test]
fn link() {
	let link = handshake();
	let initial_keys = Peer::new(&link.caller).engine.stream_keys().cloned();
	let coverage = klaw::history(link, DEPTH)
		.cover("released", |_, run| !run.listener.released.is_empty())
		.cover("repaired", |_, run| run.repaired)
		.cover("refreshed", |_, run| {
			run.caller.engine.stream_keys().cloned() != initial_keys
		})
		.cover("refresh answered", |_, run| run.refresh_answered)
		.cover("closed", |_, run| run.caller.closed && run.listener.closed)
		.check()
		.unwrap();
	assert!(coverage.stats.distinct > 50_000, "{:?}", coverage.stats);
}
