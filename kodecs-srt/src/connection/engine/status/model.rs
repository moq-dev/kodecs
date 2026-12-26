//! Model-checks [`ConnectionStatus`] across every interleaving of the events that close a
//! connection, driven as `Engine::run_timers` and `Engine::next_timer` drive it. The
//! application may close, abort, and disconnect at any time, as often as it likes.

use klaw::{Disabled, Fair, Fairness, Machine, Property, Step};

use super::*;

const FLUSH: Duration = Duration::from_secs(2);
const RECEIVE: Duration = Duration::from_secs(3);
/// The last instant an event may happen at; deadlines run past it.
const HORIZON: Instant = Instant::from_elapsed(Duration::from_secs(4));
const SOCKET: SocketId = SocketId(1);

/// A connection's status and what it waits for, with the deadlines it armed.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Shutdown {
	/// Whether the application may stop reading and the peer stop acknowledging forever, so
	/// only deadlines end the drains.
	stalls: bool,
	status: ConnectionStatus,
	now: Instant,
	/// Whether the data stream closed: the application sends no more.
	data_closed: bool,
	/// Whether the driver said its socket is gone: nothing may be sent again.
	disconnected: bool,
	peer_idle: bool,
	send_flushed: bool,
	/// Latest media playout including the margin, absent until the first send.
	playout: Option<Instant>,
	receive_drained: bool,
	output_empty: bool,
	/// Whether our SHUTDOWN waits in the output queue.
	shutdown_queued: bool,
	/// Whether the peer has our SHUTDOWN, on which it stops sending.
	shutdown_sent: bool,
	/// The deadline the sender's drain first armed.
	sender_deadline: Option<Instant>,
	/// The deadline the receiver's drain first armed.
	receiver_deadline: Option<Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Event {
	/// The application ends its data stream.
	CloseData,
	/// The application sends media with a given playout delay.
	Send(Duration),
	/// The peer's SHUTDOWN arrives.
	ShutdownPacket,
	/// The peer idle timer expires.
	PeerIdle,
	/// The application aborts the connection, or the peer breaks the protocol.
	Abort(Reason),
	/// The driver's socket is gone.
	Disconnect,
	/// The peer's media arrives.
	Receive,
	/// The sender gets everything it holds acknowledged, its packets queued for the driver.
	Flush(Duration),
	/// The receiver releases or drops everything it holds.
	Drain,
	/// The driver sends every queued packet.
	Transmit,
	/// A second passes before the next event.
	Advance,
	/// The driver wakes at the connection's next timer.
	Wake,
}

impl Shutdown {
	fn new(stalls: bool) -> Self {
		Self {
			stalls,
			status: ConnectionStatus::new(FLUSH, RECEIVE),
			now: Instant::ZERO,
			data_closed: false,
			disconnected: false,
			peer_idle: false,
			send_flushed: true,
			playout: None,
			receive_drained: true,
			output_empty: true,
			shutdown_queued: false,
			shutdown_sent: false,
			sender_deadline: None,
			receiver_deadline: None,
		}
	}

	/// Whether the network still feeds the connection, as `Engine::takes_input`
	/// decides.
	fn takes_input(&self) -> bool {
		self.status.is_open() && self.status.local_drain_deadline().is_none()
	}

	/// The status's part of `Engine::next_timer`.
	fn wake(&self) -> Option<Instant> {
		if self.status.is_closed() {
			return None;
		}
		if let Some(deadline) = self.status.local_drain_deadline() {
			return Some(if self.receive_drained { self.now } else { deadline });
		}
		self.status.next_check(
			self.now,
			self.playout,
			self.send_flushed,
			self.receive_drained,
			self.output_empty,
		)
	}

	/// The status's part of `Engine::run_timers`.
	fn poll(&mut self) {
		if self.status.is_closed() {
			return;
		}
		if self.status.local_drain_deadline().is_some() {
			self.status
				.check_receive_close_timeout(self.now, self.receive_drained, SOCKET);
			return;
		}
		self.status
			.check_receive_close_timeout(self.now, self.receive_drained, SOCKET);
		if self.status.check_sender_shutdown(
			self.now,
			self.playout,
			self.send_flushed,
			self.receive_drained,
			self.output_empty,
		) {
			self.output_empty = false;
			self.shutdown_queued = true;
		}
	}

	fn record(&mut self) {
		self.sender_deadline = self.sender_deadline.or(self.status.sender_deadline());
		if let ReceiverStatus::Drain(deadline) = self.status.receiver {
			self.receiver_deadline.get_or_insert(deadline);
		}
	}

	/// Whether either direction started closing.
	fn closing(&self) -> bool {
		!matches!(self.status.sender, SenderStatus::Open(_)) || !matches!(self.status.receiver, ReceiverStatus::Open(_))
	}
}

impl Shutdown {
	fn apply(&mut self, event: Event) -> Result<(), Disabled> {
		use Event::*;
		let now = self.now;
		match event {
			Abort(reason) => {
				if self.takes_input() {
					self.output_empty = false;
					self.shutdown_queued = true;
				}
				if self.status.is_open() {
					self.status.close(reason);
				}
			}
			Disconnect => {
				self.output_empty = true;
				if self.takes_input() {
					self.disconnected = true;
					self.status.disconnect(now);
				}
			}
			CloseData => {
				if self.takes_input() {
					self.data_closed = true;
					self.status.on_data_stream_closed(now);
				}
			}
			Send(delay) if self.takes_input() && !self.data_closed && self.send_flushed => {
				self.send_flushed = false;
				self.playout = self.playout.max(Some(now.saturating_add(delay)));
			}
			ShutdownPacket if self.takes_input() => self.status.handle_shutdown_packet(now, SOCKET),
			PeerIdle if self.takes_input() && !self.peer_idle => {
				self.peer_idle = true;
				// `Output::shutdown` replaces the queue with a SHUTDOWN.
				self.output_empty = false;
				self.shutdown_queued = true;
				self.status.peer_idle(now);
			}
			// Each packet may queue an ACK or NAK.
			Receive if self.takes_input() && !self.shutdown_sent && (self.receive_drained || self.output_empty) => {
				self.receive_drained = false;
				self.output_empty = false;
			}
			Flush(margin) if self.takes_input() && !self.send_flushed => {
				// A full ACK can change the RTT margin during drain.
				if self.data_closed {
					self.playout = self.playout.map(|at| at.saturating_add(margin));
				}
				self.send_flushed = true;
				self.output_empty = false;
			}
			Drain if self.status.is_open() && !self.receive_drained => self.receive_drained = true,
			Transmit if !self.output_empty => {
				self.output_empty = true;
				self.shutdown_sent |= self.shutdown_queued;
			}
			Advance if self.status.is_open() && now < HORIZON => self.now = now.saturating_add(Duration::from_secs(1)),
			// A deadline still due after a poll, such as the sender's drain passing as its
			// shutdown does, wakes the driver at once.
			Wake => match self.wake() {
				Some(wake) if wake >= now => self.now = wake,
				_ => return Err(Disabled),
			},
			_ => return Err(Disabled),
		}
		// An event can arm a deadline that the poll after it passes.
		self.record();
		self.poll();
		self.record();
		Ok(())
	}
}

impl Machine for Shutdown {
	type Event = Event;

	fn events(&self, out: &mut Vec<Event>) {
		use Event::*;
		out.extend([
			CloseData,
			Send(Duration::from_secs(1)),
			Send(Duration::from_secs(3)),
			ShutdownPacket,
			PeerIdle,
			Abort(Reason::Aborted),
			Abort(Reason::Protocol),
			Disconnect,
			Receive,
			Flush(Duration::ZERO),
			Flush(Duration::from_secs(1)),
			Drain,
			Transmit,
			Advance,
			Wake,
		]);
	}

	fn step(&self, event: Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
		let mut next = self.clone();
		next.apply(event)?;
		cx.replace(next);
		Ok(())
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.status.close_cause().is_some() != (self.closing() || self.status.is_closed()) {
			return Err("CauseExactlyWhileClosingOrClosed");
		}
		if self.peer_idle && self.status.sender != SenderStatus::Closed {
			return Err("PeerIdleClosesSender");
		}
		// An abort's SHUTDOWN cuts playout short on purpose.
		if self.shutdown_queued
			&& self.status.is_open()
			&& self.receiver_deadline.is_none()
			&& self.sender_deadline.is_some_and(|timeout| self.now < timeout)
			&& self.playout.is_some_and(|playout| self.now < playout)
		{
			return Err("ShutdownBeforePlayout");
		}
		if self.disconnected && !self.output_empty {
			return Err("SilentOnceDisconnected");
		}
		// A driver that wakes at once to find nothing to do spins.
		if self.wake().is_some_and(|wake| wake <= self.now) {
			let mut polled = self.clone();
			polled.poll();
			if polled.status == self.status {
				return Err("NoSpin");
			}
		}
		Ok(())
	}

	fn transition(&self, event: &Event, next: &Self) -> Result<(), &'static str> {
		use Event::*;
		let cause = match event {
			CloseData => Some(Reason::Local),
			ShutdownPacket => Some(Reason::Shutdown),
			Disconnect => Some(Reason::Socket),
			PeerIdle => Some(Reason::PeerIdle),
			Abort(reason) => Some(*reason),
			_ => None,
		};
		if next.status.close_cause() != self.status.close_cause().or(cause) {
			return Err("FirstCloseCauseWins");
		}
		if self.status.is_closed() && next.status != self.status {
			return Err("ClosedStaysClosed");
		}
		// An abort bypasses both drains.
		if matches!(event, Abort(_)) {
			return next.status.is_closed().then_some(()).ok_or("AbortCloses");
		}
		// Unless the peer is gone, the sender stops only once it flushed or its deadline passed.
		if self.status.sender != SenderStatus::Closed
			&& next.status.sender == SenderStatus::Closed
			&& !matches!(event, PeerIdle | Disconnect)
			&& !(next.send_flushed && next.output_empty)
			&& next.sender_deadline.is_none_or(|deadline| next.now < deadline)
		{
			return Err("SenderDrainKeepsMedia");
		}
		if self.status.is_closed() || next.status.is_open() {
			return Ok(());
		}
		// The receiver drained: what it held is released, or its deadline passed.
		match next.receiver_deadline {
			Some(deadline) if next.receive_drained || next.now >= deadline => {}
			Some(_) => return Err("ReceiverDrainKeepsMedia"),
			None => return Err("ClosedWithoutDraining"),
		}
		Ok(())
	}
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Class {
	Flush,
	Drain,
	Transmit,
	Wake,
}

impl Fair for Shutdown {
	type Class = Class;

	fn fairness(&self, event: &Event, _next: &Self, out: &mut Vec<Fairness<Class>>) {
		let class = match event {
			Event::Flush(_) if self.stalls => return,
			Event::Drain if self.stalls => return,
			Event::Flush(_) => Class::Flush,
			Event::Drain => Class::Drain,
			Event::Transmit => Class::Transmit,
			Event::Wake => Class::Wake,
			_ => return,
		};
		out.push(Fairness::Weak(class));
	}
}

const MAX_STATES: usize = 200_000;

/// Closing either direction closes the link, whatever the application reads and the peer
/// acknowledges or sends.
#[test]
fn shutdown_closes() {
	let closes = [Property::leads_to(
		"ClosingCloses",
		Shutdown::closing,
		|model: &Shutdown| model.status.is_closed(),
	)];
	for stalls in [false, true] {
		let stats = klaw::checker(Shutdown::new(stalls))
			.max_states(MAX_STATES)
			.live(&closes)
			.unwrap();
		assert!(stats.stats.distinct > 1_000, "{stats:?}");
	}
}

/// The model reaches each way a connection closes.
#[test]
fn shutdown_reaches_each_close() {
	let witness = |goal: fn(&Shutdown) -> bool| {
		klaw::checker(Shutdown::new(false))
			.max_states(MAX_STATES)
			.find(goal)
			.unwrap()
			.is_some()
	};
	// A flushed sender can wait for playout either side of its hard deadline.
	for capped in [false, true] {
		assert!(
			klaw::checker(Shutdown::new(false))
				.max_states(MAX_STATES)
				.find(|m| m.send_flushed
					&& m.output_empty
					&& m.receiver_deadline.is_none()
					&& matches!(m.status.sender, SenderStatus::Shutdown(timeout)
					if m.playout.is_some_and(|at| m.now < at && (at > timeout) == capped)))
				.unwrap()
				.is_some()
		);
	}
	// The sender drains its media, then closes the link.
	assert!(witness(|m| m.status.is_closed()
		&& m.status.close_cause() == Some(Reason::Local)
		&& m.receiver_deadline.is_some()
		&& m.sender_deadline.is_some_and(|deadline| m.now < deadline)
		&& m.send_flushed));
	// The sender's drain deadline passes with media still unacknowledged.
	assert!(witness(|m| m.status.is_closed()
		&& m.status.sender == SenderStatus::Closed
		&& m.receiver_deadline.is_some()
		&& !m.peer_idle
		&& !m.disconnected
		&& !m.send_flushed));
	// The receiver's drain deadline passes after ours, with a peer that sends on.
	assert!(witness(|m| m.status.is_closed()
		&& m.status.close_cause() == Some(Reason::Local)
		&& m.shutdown_sent
		&& !m.peer_idle
		&& !m.disconnected
		&& m.receiver_deadline.is_some_and(|deadline| m.now >= deadline)
		&& !m.receive_drained));
	// The receiver releases what it holds after the peer's SHUTDOWN.
	assert!(witness(|m| m.status.is_closed()
		&& m.status.close_cause() == Some(Reason::Shutdown)
		&& m.status.sender != SenderStatus::Closed
		&& !m.peer_idle
		&& m.receiver_deadline.is_some()));
	// The receiver's drain deadline passes with media still held, after the peer went idle.
	assert!(witness(|m| m.status.is_closed()
		&& m.status.close_cause() == Some(Reason::PeerIdle)
		&& m.receiver_deadline.is_some_and(|deadline| m.now >= deadline)
		&& !m.receive_drained));
	assert!(witness(|m| m.status.close_cause() == Some(Reason::Socket)));
	assert!(witness(|m| m.status.close_cause() == Some(Reason::Aborted)));
	assert!(witness(|m| m.status.close_cause() == Some(Reason::Protocol)));
	// A lost socket still leaves time to release what arrived, whatever else began closing.
	assert!(witness(|m| m.disconnected && m.status.is_open() && !m.receive_drained));
	assert!(witness(|m| m.disconnected
		&& m.status.is_closed()
		&& m.status.close_cause() == Some(Reason::Local)));
	// An abort's SHUTDOWN outlasts the connection, until it is sent or the socket is lost.
	assert!(witness(|m| m.status.is_closed()
		&& m.shutdown_queued
		&& !m.output_empty));
	assert!(witness(|m| m.peer_idle && m.status.close_cause() == Some(Reason::Local)));
}
