//! Replays every bounded order of calls on a real [`Connection`], dialed or accepted, with a real peer: sending,
//! closing, aborting, and disconnecting, each as often as it likes, between datagrams, sends, and
//! ticks. Whatever the order, it reports one end, its first cause, after everything else.

use std::collections::HashSet;

use klaw::{Disabled, History, ReplayCx};
use rand::{SeedableRng, rngs::StdRng};

use super::*;
use crate::{
	Listener,
	tests::peer::{CALLER, LISTENER, Peer},
};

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
	/// Spend no repair budget, allowing segmented sends.
	Limited,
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
		let rng = &mut StdRng::seed_from_u64(2);
		let (peer, connection) = if accepted {
			let mut listener = Listener::new(now, &config, &mut StdRng::seed_from_u64(1));
			Peer::calling(now, &config, &mut listener, rng)
		} else {
			(
				Peer::listening(now, &config, rng),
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
				let connection = self.peer.connected().ok_or(Disabled)?;
				if call == Call::PeerClose {
					connection.close(now);
				} else {
					// It may have closed.
					let _ = connection.send(now, now, Bytes::from_static(b"reply"));
				}
			}
			Call::Transmit | Call::Limited => {
				if !self.transmit(&mut out, call == Call::Limited) {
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
					self.transmit(&mut out, false);
					self.turn(&mut out);
				}
				self.now = end;
			}
		}
		self.turn(&mut out);
		Ok(())
	}

	/// Send the listener everything the caller has to send, and return whether that was anything.
	fn transmit(&mut self, out: &mut Vec<Vec<u8>>, limited: bool) -> bool {
		let mut buf = Vec::new();
		let mut sent = false;
		let (budget, max) = if limited { (0, 2) } else { (u64::MAX, 1) };
		while let Some(tx) = self.connection.poll_transmit(self.now, budget, max, &mut buf) {
			sent = true;
			self.check(tx.retransmitted <= budget, "RepairBudget");
			let datagrams = buf.chunks(tx.segment_size.unwrap_or(buf.len()));
			self.check(datagrams.len() <= max, "BatchLimit");
			for packet in datagrams {
				self.peer.handle(self.now, packet, out);
			}
		}
		self.check(!(sent && self.disconnected), "SilentOnceDisconnected");
		let over = self.over();
		self.check(!(sent && over), "ClosedComesLast");
		sent
	}

	/// Run both sides' timers and take everything but datagrams from the caller.
	fn turn(&mut self, out: &mut Vec<Vec<u8>>) {
		self.connection.handle_timeout(self.now);
		self.peer.drive(self.now, out);
		self.flight.append(out);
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
			Send, Close, Abort, Disconnect, PeerSend, PeerClose, Transmit, Limited, Arrive, Tick,
		]);
	}

	fn replay(&self, history: &[Call], cx: &mut ReplayCx) -> Result<Run, Disabled> {
		let mut run = Run::new(matches!(self, Self::Accepted));
		if let Self::Accepted = self {
			run.turn(&mut Vec::new());
			assert!(matches!(run.events[..], [Event::Connected(_)]));
		}
		if let Self::Dialed = self {
			for call in [Call::Transmit, Call::Arrive, Call::Transmit, Call::Arrive] {
				run.call(call)?;
			}
			assert!(matches!(run.events[..], [Event::Connected(_)]));
		}
		for call in history {
			run.call(*call)?;
			if let Some(rule) = run.broken {
				cx.rule(Err(rule));
				break;
			}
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

	fn replay(&self, history: &[Call], cx: &mut ReplayCx) -> Result<Run, Disabled> {
		let mut run = self.0.replay(history, cx)?;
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
		if run.refuses && run.peer.has_connected() {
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
	let covered = klaw::history(Settled(start))
		.up_to(depth)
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
		klaw::history(Settled(Calls::Dialed))
			.up_to(5)
			.find(|_, run| goal(run))
			.unwrap()
			.expect("a dialed connection reaches the goal");
	};
	// An abort still refuses a caller once a close began.
	klaw::history(Settled(Calls::Accepted))
		.up_to(2)
		.find(|_, run| run.peer.refused() && run.reason == Some(Reason::Local))
		.unwrap()
		.expect("an abort after close refuses the caller");
	find(|run| run.over() && run.reason == Some(Reason::Shutdown));
	// Media that arrived before the socket was lost is still released.
	find(|run| run.over() && run.reason == Some(Reason::Socket) && run.released > 0);
	find(|run| run.over() && run.reason == Some(Reason::Local) && run.disconnected && run.released > 0);
}
