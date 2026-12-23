//! Replays every bounded order of calls on a real [`Connection`], dialed or accepted, with a real peer: sending,
//! closing, aborting, and disconnecting, each as often as it likes, between datagrams, sends, and
//! ticks. Whatever the order, it reports one end, its first cause, after everything else.

use std::collections::HashSet;

use klaw::{Disabled, History};
use rand::{SeedableRng, rngs::StdRng};

use super::{
	parity::{CALLER, LISTENER, Peer, serialize},
	*,
};
use crate::{listener::accept::Listener, settings::ConnInitSettings};

/// Coarser than the latency, so a tick can release what arrived a tick before.
const TICK: Duration = Duration::from_millis(70);
const LATENCY: Duration = Duration::from_millis(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Call {
	Send,
	Close,
	Abort,
	Disconnect,
	/// The listener's application sends a payload.
	PeerSend,
	/// It ends its stream.
	PeerClose,
	/// Everything the caller has to send is sent, and arrives.
	Transmit,
	/// Everything the listener sent arrives.
	Arrive,
	/// [`TICK`] passes, each side waking when it asked to.
	Tick,
}

/// Where histories start.
#[derive(Clone, Copy, Debug)]
enum Calls {
	/// A call the connection is making.
	Dialing,
	/// One the listener answered.
	Dialed,
	/// One a [`Listener`] accepted, whose response has yet to be sent.
	Accepted,
}

struct Run {
	now: Instant,
	connection: Connection,
	peer: Peer,
	/// Datagrams on their way to the caller.
	flight: Vec<Vec<u8>>,
	/// The sequence numbers of the listener's payloads that reached the caller, and how many it
	/// released.
	arrived: HashSet<[u8; 4]>,
	released: usize,
	events: Vec<Event>,
	/// The first thing to end the connection.
	reason: Option<Reason>,
	aborted: bool,
	/// Whether the abort came before the caller's response left.
	refuses: bool,
	disconnected: bool,
	broken: Option<&'static str>,
}

impl Run {
	fn new(accepted: bool) -> Self {
		let now = Instant::from_elapsed(Duration::from_secs(1));
		let dial = Dial {
			remote: LISTENER.into(),
			local: Some(CALLER.0.into()),
			stream_id: None,
			encryption: None,
		};
		let config = Config::default()
			.with_latency(LATENCY)
			.and_then(|config| config.with_peer_latency(LATENCY))
			.unwrap();
		let settings = ConnInitSettings {
			send_latency: LATENCY,
			recv_latency: LATENCY,
			..ConnInitSettings::default()
		};
		let rng = &mut StdRng::seed_from_u64(2);
		let (peer, connection) = if accepted {
			let mut listener = Listener::new(now, &config, &mut StdRng::seed_from_u64(1));
			Peer::calling(now, settings, &mut listener, rng)
		} else {
			(
				Peer::new(now, settings, false, rng),
				Connection::dial(now, dial, &config, &mut StdRng::seed_from_u64(1)),
			)
		};
		Self {
			now,
			connection,
			peer,
			flight: Vec::new(),
			arrived: HashSet::new(),
			released: 0,
			events: Vec::new(),
			reason: None,
			aborted: false,
			refuses: false,
			disconnected: false,
			broken: None,
		}
	}

	fn over(&self) -> bool {
		matches!(self.events.last(), Some(Event::Closed(_)))
	}

	fn check(&mut self, holds: bool, rule: &'static str) {
		if !holds {
			self.broken.get_or_insert(rule);
		}
	}

	fn call(&mut self, call: Call) -> Result<(), Disabled> {
		let now = self.now;
		let mut out = Vec::new();
		match call {
			Call::Send => {
				let sent = self.connection.send(now, now, Bytes::from_static(b"media"));
				let expected = match self.reason {
					Some(_) => Err(SendError::Closed),
					None if self.events.is_empty() => Err(SendError::Connecting),
					None => Ok(()),
				};
				self.check(sent == expected, "SendSaysWhy");
			}
			Call::Close => {
				self.connection.close(now);
				self.reason.get_or_insert(Reason::Local);
			}
			Call::Abort => {
				self.refuses |= self.peer.waits();
				self.connection.abort(now);
				self.reason.get_or_insert(Reason::Aborted);
				self.aborted = true;
			}
			Call::Disconnect => {
				self.connection.disconnect(now);
				self.reason.get_or_insert(Reason::Socket);
				self.disconnected = true;
			}
			Call::PeerSend | Call::PeerClose => {
				let connection = self.peer.connection.as_mut().ok_or(Disabled)?;
				let payload = Bytes::from_static(b"reply");
				connection.handle_data_input(now, (call == Call::PeerSend).then_some((now, payload)));
			}
			Call::Transmit => {
				if !self.transmit(&mut out) {
					return Err(Disabled);
				}
			}
			Call::Arrive => {
				if self.flight.is_empty() {
					return Err(Disabled);
				}
				for datagram in std::mem::take(&mut self.flight) {
					// What arrives while the connection takes input is released, unless aborted.
					let header = *datagram.first_chunk::<4>().expect("a header");
					if !self.over() && !self.disconnected {
						if header[0] & 0x80 == 0 {
							self.arrived.insert(header);
						} else if header[..2] == [0x80, 5] {
							self.reason.get_or_insert(Reason::Shutdown);
						}
					}
					let received = Received::new(self.connection.remote, None, &datagram[..]);
					self.connection.handle(now, received);
				}
			}
			Call::Tick => {
				let end = now.saturating_add(TICK);
				let mut wakes = 0;
				while let Some(wake) = self.connection.poll_timeout().filter(|wake| *wake < end) {
					wakes += 1;
					if wakes > 100 {
						self.check(false, "NoSpin");
						break;
					}
					self.now = wake;
					self.transmit(&mut out);
					self.turn(&mut out);
				}
				self.now = end;
			}
		}
		self.turn(&mut out);
		Ok(())
	}

	/// Send the listener everything the caller has to send, and return whether that was anything.
	fn transmit(&mut self, out: &mut Vec<Packet>) -> bool {
		let mut buf = Vec::new();
		let mut sent = false;
		while self.connection.poll_transmit(self.now, u64::MAX, 1, &mut buf).is_some() {
			sent = true;
			self.peer.handle(self.now, &buf, out);
		}
		self.check(!(sent && self.disconnected), "SilentOnceDisconnected");
		let over = self.over();
		self.check(!(sent && over), "ClosedComesLast");
		sent
	}

	/// Run both sides' timers and take everything but datagrams from the caller.
	fn turn(&mut self, out: &mut Vec<Packet>) {
		self.connection.handle_timeout(self.now);
		self.peer.drive(self.now, out);
		self.flight.extend(out.drain(..).map(|packet| serialize(&packet)));
		while self.connection.poll_recv(self.now).is_some() {
			self.released += 1;
			let over = self.over();
			self.check(!over, "ClosedComesLast");
		}
		while let Some(event) = self.connection.poll_event() {
			let first = self.events.is_empty();
			let over = self.over();
			self.check(!over, "ClosedOnce");
			self.check(first || !matches!(event, Event::Connected(_)), "ConnectedFirst");
			if let Event::Closed(reason) = event {
				self.check(self.reason == Some(reason), "FirstCauseWins");
			}
			self.events.push(event);
		}
		let waits = self.connection.poll_timeout().is_some();
		let over = self.over();
		self.check(waits != over, "WakesUntilClosed");
	}

	/// Let everything happen until nothing is left to.
	fn settle(&mut self) {
		for _ in 0..400 {
			while self.call(Call::Transmit).is_ok() | self.call(Call::Arrive).is_ok() {}
			if self.over() {
				return;
			}
			let _ = self.call(Call::Tick);
		}
	}
}

impl History for Calls {
	type Event = Call;
	type Observation = Run;

	fn events(&self, _: &[Call], _: &Run, out: &mut Vec<Call>) {
		use Call::*;
		out.extend([
			Send, Close, Abort, Disconnect, PeerSend, PeerClose, Transmit, Arrive, Tick,
		]);
	}

	fn replay(&self, history: &[Call]) -> Result<Run, Disabled> {
		let mut run = Run::new(matches!(self, Self::Accepted));
		if let Self::Accepted = self {
			run.turn(&mut Vec::new());
			assert!(matches!(run.events[..], [Event::Connected(_)]));
		}
		if let Self::Dialed = self {
			for call in [Call::Transmit, Call::Arrive, Call::Transmit, Call::Arrive] {
				run.call(call)?;
			}
			// The listener's first keepalive sets the caller's idea of its clock.
			run.now = run.now.saturating_add(Duration::from_secs(1));
			run.turn(&mut Vec::new());
			run.call(Call::Arrive)?;
			assert!(matches!(run.events[..], [Event::Connected(_)]));
		}
		for call in history {
			run.call(*call)?;
		}
		Ok(run)
	}

	fn invariant(&self, run: &Run) -> Result<(), &'static str> {
		run.broken.map_or(Ok(()), Err)
	}
}

/// A history's end, once everything in flight and queued has settled.
struct Settled(Calls);

impl History for Settled {
	type Event = Call;
	type Observation = Run;

	fn events(&self, history: &[Call], run: &Run, out: &mut Vec<Call>) {
		self.0.events(history, run, out);
	}

	fn replay(&self, history: &[Call]) -> Result<Run, Disabled> {
		let mut run = self.0.replay(history)?;
		if run.reason.is_some() {
			run.settle();
		}
		Ok(run)
	}

	fn invariant(&self, run: &Run) -> Result<(), &'static str> {
		self.0.invariant(run)?;
		if run.reason.is_some() && !run.over() {
			return Err("ClosingCloses");
		}
		// Unless the socket was lost before the refusal left.
		if run.over() && !run.disconnected && run.refuses != run.peer.refused() {
			return Err("AbortRefusesAWaitingCaller");
		}
		if run.refuses && run.peer.connection.is_some() {
			return Err("RefusedNeverConnects");
		}
		// Only an abort drops what arrived.
		if run.over() && run.released != run.arrived.len() && !run.aborted {
			return Err("ReleasesWhatArrived");
		}
		Ok(())
	}
}

fn check(start: Calls, depth: usize) {
	let covered = klaw::history(Settled(start), depth)
		.cover("local", |_, run| run.over() && run.reason == Some(Reason::Local))
		.cover("aborted", |_, run| run.over() && run.reason == Some(Reason::Aborted))
		.cover("socket", |_, run| run.over() && run.reason == Some(Reason::Socket))
		.check()
		.unwrap();
	assert!(covered.stats.distinct > 1_000, "{:?}", covered.stats);
}

#[test]
fn calls_in_any_order_once_dialed() {
	check(Calls::Dialed, 5);
}

#[test]
fn calls_in_any_order_while_dialing() {
	check(Calls::Dialing, 6);
}

#[test]
fn calls_in_any_order_once_accepted() {
	check(Calls::Accepted, 5);
}

#[test]
fn calls_reach_what_they_check() {
	let find = |goal: fn(&Run) -> bool| {
		klaw::history(Settled(Calls::Dialed), 5)
			.find(|_, run| goal(run))
			.unwrap();
	};
	// An abort still refuses a caller once a close began.
	klaw::history(Settled(Calls::Accepted), 2)
		.find(|_, run| run.peer.refused() && run.reason == Some(Reason::Local))
		.unwrap();
	find(|run| run.over() && run.reason == Some(Reason::Shutdown));
	// Media that arrived before the socket was lost is still released.
	find(|run| run.over() && run.reason == Some(Reason::Socket) && run.released > 0);
	find(|run| run.over() && run.reason == Some(Reason::Local) && run.disconnected && run.released > 0);
}
